mod audit;
mod overlay;
mod recovery;

use std::fs;

use rusqlite::Connection;
use skill_issue_adapters::{
    config::CentralAliasOverlayStore, library_fs::ContainedLibraryFs, sqlite_store::SqliteStore,
};
use skill_issue_application::{
    library::{
        AliasApplyGuard, AliasUpsertInput, AliasesDeps, IndexDeps, apply_alias_upsert,
        index_library_with_overlay, plan_alias_upsert, rollback_alias_overlay,
    },
    ports::{AliasOverlayStorePort, RootKind, ScopedSkillRoot, StateStorePort},
};
use skill_issue_domain::{
    governance::{
        AliasOverlayEntry, AliasOverlayFile, EvidencePins, EvidenceStatus, OVERLAY_SCHEMA_VERSION,
        OverlayStatus, ScopeTier,
    },
    session::{BindingStatus, HarnessNamespace, ScopeKey, SessionRef},
};

use super::super::{
    TestResult,
    catalog::{inspect_canonical_schema, retrieval_root, write_custom_skill},
    database,
};
use super::v5::create_v4_db;

fn create_v5_db(path: &std::path::Path) -> TestResult<Connection> {
    let db = create_v4_db(path)?;
    db.execute_batch(
        "ALTER TABLE skills ADD COLUMN indexed_token_count INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE skills ADD COLUMN is_recommendable INTEGER NOT NULL DEFAULT 1;
         CREATE VIRTUAL TABLE IF NOT EXISTS skills_fts_vocab USING fts5vocab(skills_fts, instance);
         DROP TRIGGER IF EXISTS trg_skills_fts_update;
         CREATE TRIGGER trg_skills_fts_update AFTER UPDATE OF scope_root_id, skill_id, name, description, search_keywords, search_headings, search_body ON skills BEGIN
             DELETE FROM skills_fts WHERE rowid = old.rowid_id;
             INSERT INTO skills_fts(rowid, scope_root_id, skill_id, name, description, keywords, headings, body_text)
             VALUES (new.rowid_id, new.scope_root_id, new.skill_id, new.name, new.description,
                     new.search_keywords, new.search_headings, new.search_body);
         END;
         PRAGMA user_version = 5;",
    )?;
    Ok(db)
}

#[test]
fn populated_v5_migrates_idempotently_to_v6_preserving_sessions_and_text_digest() -> TestResult {
    // Arrange
    let (dir, clean, clock) = database()?;
    let path = dir.path().join("populated-v5.db");
    let old = create_v5_db(&path)?;
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj"),
        "sess-v5",
    )?;
    let pk = skill_issue_adapters::sqlite_store::session_primary_key(&session.key);
    old.execute_batch(&format!(
        "UPDATE catalog_meta SET revision = 4 WHERE singleton = 1;
         INSERT INTO skill_roots VALUES ('global', 'global', NULL, '/skills', 10, 100);
         INSERT INTO skills(scope_root_id, skill_id, rel_path, canonical_dir, name, description,
            search_keywords, search_headings, search_body, is_active, is_recommendable,
            indexed_token_count, content_fingerprint, file_sha256, body_bytes, token_estimate,
            mtime_ns, indexed_at_ms)
         VALUES ('global', 'pdf', 'pdf/SKILL.md', '/skills/pdf', 'PDF', 'Extract PDF',
            'pdf', '', 'body', 1, 1, 5, 'sha256:fp-1', 'sha256:text-1', 20, 5, 1, 100);
         INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, created_at_ms, updated_at_ms)
         VALUES ('{pk}', '\"Codex\"', '{{\"Root\":\"sess-v5\"}}', '/proj', '/proj', 1, 1, 1);
         INSERT INTO session_skill_states(session_pk, scope_root_id, skill_id, content_fingerprint,
            context_generation, delivery_state, delivered_via, updated_at_ms)
         VALUES ('{pk}', 'global', 'pdf', 'sha256:fp-1', 1, 'delivered', 'mcp', 2);"
    ))?;
    drop(old);

    // Act
    let upgraded = SqliteStore::open_with_clock(&path, clock.clone())?;
    drop(upgraded);
    let reopened = SqliteStore::open_with_clock(&path, clock)?;
    let db = Connection::open(reopened.path())?;
    let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let actual_schema = inspect_canonical_schema(&db)?;
    let expected_schema = inspect_canonical_schema(&Connection::open(clean.path())?)?;
    let record = reopened
        .load_skill_record("/proj", "pdf")?
        .ok_or("missing migrated skill")?;
    let snap = reopened
        .load_session_snapshot(&session, 10_000)?
        .ok_or("missing migrated session")?;

    // Assert
    assert_eq!(version, 6);
    assert_eq!(actual_schema, expected_schema);
    assert_eq!(record.governance.text_digest, "sha256:text-1");
    assert_eq!(record.governance.scope_tier, ScopeTier::Global);
    assert_eq!(record.governance.overlay_status, OverlayStatus::None);
    assert_eq!(snap.catalog_revision, 4);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    Ok(())
}

#[test]
fn preview_v6_discards_unproven_attestation_and_preserves_catalog_on_reopen() -> TestResult {
    let (dir, store, clock) = database()?;
    let (_, _, text_digest) = overlay::setup_single_skill(&dir, &store)?;
    let db = Connection::open(store.path())?;
    db.execute_batch(
        "ALTER TABLE catalog_meta DROP COLUMN overlay_json;
         INSERT INTO local_replay_attestations VALUES (1, 'old', 'old', 'old', 'old', 12);
         UPDATE skills SET evidence_status = 'local_replay_verified';",
    )?;
    drop(db);

    let upgraded = SqliteStore::open_with_clock(store.path(), clock)?;
    let attestation = upgraded.load_local_replay_attestation()?;
    let snapshot = upgraded.load_governance_audit_snapshot("/proj")?;

    assert_eq!(attestation, None);
    assert_eq!(snapshot.overlay, None);
    assert_eq!(snapshot.visible_winners[0].digest, text_digest);
    assert_eq!(
        snapshot.visible_winners[0].governance.evidence_status,
        Some(skill_issue_domain::governance::EffectiveEvidenceStatus::StaleUnverified)
    );
    Ok(())
}

fn seed_delivered_session(
    store: &SqliteStore,
    host_id: &str,
    skill_id: &str,
    fingerprint: &str,
) -> TestResult<SessionRef> {
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj"),
        host_id,
    )?;
    let pk = skill_issue_adapters::sqlite_store::session_primary_key(&session.key);
    let raw_db = Connection::open(store.path())?;
    raw_db.execute_batch(&format!(
        "INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, created_at_ms, updated_at_ms)
         VALUES ('{pk}', '\"Codex\"', '{{\"Root\":\"{host_id}\"}}', '/proj', '/proj', 1, 1, 1);
         INSERT INTO session_skill_states(session_pk, scope_root_id, skill_id, content_fingerprint,
            context_generation, delivery_state, delivered_via, updated_at_ms)
         VALUES ('{pk}', 'global', '{skill_id}', '{fingerprint}', 1, 'delivered', 'mcp', 2);"
    ))?;
    Ok(session)
}

#[test]
fn alias_only_update_indexes_aliases_while_preserving_delivered_binding() -> TestResult {
    // Arrange
    let (dir, store, clock) = database()?;
    let root_dir = dir.path().join("global");
    write_custom_skill(
        &root_dir,
        "pdf-tool",
        "PDF Tool",
        "Extract text from PDF files",
        "pdf",
        "Body instructions",
    )?;
    let root = retrieval_root(&root_dir, RootKind::Global, "global", 10, None)?;
    let fs = ContainedLibraryFs::new([root.clone()], dir.path().join("backups"))?
        .with_cache_dir(dir.path().join("cache"))?;
    let index_deps = IndexDeps {
        store: &store,
        fs: &fs,
    };
    index_library_with_overlay(&index_deps, std::slice::from_ref(&root), None, None)?;
    let initial = store
        .load_skill_record("/proj", "pdf-tool")?
        .ok_or("missing initial skill")?;
    let session =
        seed_delivered_session(&store, "sess-deliv", "pdf-tool", &initial.key.version_hash)?;
    let overlay_store = CentralAliasOverlayStore::new(
        dir.path().join("config/aliases.toml"),
        dir.path().join("backups"),
        dir.path().join("cache"),
    )?;
    let deps = AliasesDeps {
        overlay: &overlay_store,
        fs: &fs,
        store: &store,
        clock: clock.as_ref(),
        overlay_enabled: true,
    };
    let input = AliasUpsertInput {
        namespace: "global".into(),
        skill_id: "pdf-tool".into(),
        aliases: vec!["кварцевый-алиас".into(), "quartzalias".into()],
        roles: vec!["specialist".into()],
        domain: Some("docs".into()),
        expected_text_digest: None,
        evidence_status: EvidenceStatus::OperatorReviewedUntested,
        pins: EvidencePins::default(),
    };

    // Act
    let plan = plan_alias_upsert(&deps, std::slice::from_ref(&root), &input)?;
    let applied = apply_alias_upsert(
        &deps,
        std::slice::from_ref(&root),
        &input,
        &AliasApplyGuard {
            plan_id: plan.plan_id.clone(),
            expected_sha256: plan.pre_image_sha256.clone(),
            confirm_maintenance: true,
        },
    )?;
    let updated = store
        .load_skill_record("/proj", "pdf-tool")?
        .ok_or("missing updated skill")?;
    let hits = store.query_lexical_candidates("/proj", "quartzalias")?;
    let snap = store
        .load_session_snapshot(&session, 10_000)?
        .ok_or("missing session snapshot")?;

    // Assert
    assert_eq!(updated.key.version_hash, initial.key.version_hash);
    assert_eq!(updated.governance.overlay_status, OverlayStatus::Active);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record.key.skill_id, "pdf-tool");
    assert_eq!(snap.catalog_revision, applied.catalog_revision);
    assert_eq!(snap.bindings[0].status, BindingStatus::Delivered);
    Ok(())
}

#[test]
fn stale_digest_and_ambiguous_namespace_quarantine_entries_out_of_fts() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let global_dir = dir.path().join("global");
    let extra_a_dir = dir.path().join("extra-a");
    let extra_b_dir = dir.path().join("extra-b");
    write_custom_skill(&global_dir, "alpha", "Alpha", "Alpha desc", "alpha", "body")?;
    write_custom_skill(&extra_a_dir, "beta", "Beta", "Beta desc", "beta", "body")?;
    write_custom_skill(
        &extra_b_dir,
        "gamma",
        "Gamma",
        "Gamma desc",
        "gamma",
        "body",
    )?;
    let global = retrieval_root(&global_dir, RootKind::Global, "global", 10, None)?;
    let extra_a = ScopedSkillRoot {
        portable_namespace: Some("dup-ns".into()),
        ..retrieval_root(&extra_a_dir, RootKind::Extra, "extra:a", 50, None)?
    };
    let extra_b = ScopedSkillRoot {
        portable_namespace: Some("dup-ns".into()),
        ..retrieval_root(&extra_b_dir, RootKind::Extra, "extra:b", 50, None)?
    };
    let roots = [global, extra_a, extra_b];
    let fs = ContainedLibraryFs::new(roots.clone(), dir.path().join("backups"))?
        .with_cache_dir(dir.path().join("cache"))?;
    let stale_overlay = AliasOverlayFile {
        schema_version: OVERLAY_SCHEMA_VERSION,
        entries: vec![
            AliasOverlayEntry {
                namespace: "global".into(),
                skill_id: "alpha".into(),
                expected_text_digest: format!("sha256:{}", "0".repeat(64)),
                aliases: vec!["neverindexstale".into()],
                roles: Vec::new(),
                domain: None,
                evidence_status: EvidenceStatus::OperatorReviewedUntested,
                approved_at_ms: 100,
                pins: EvidencePins::default(),
            },
            AliasOverlayEntry {
                namespace: "dup-ns".into(),
                skill_id: "beta".into(),
                expected_text_digest: format!("sha256:{}", "1".repeat(64)),
                aliases: vec!["neverindexambig".into()],
                roles: Vec::new(),
                domain: None,
                evidence_status: EvidenceStatus::OperatorReviewedUntested,
                approved_at_ms: 100,
                pins: EvidencePins::default(),
            },
        ],
        malformed_entries: Vec::new(),
    };

    // Act
    let summary = index_library_with_overlay(
        &IndexDeps {
            store: &store,
            fs: &fs,
        },
        &roots,
        Some(&stale_overlay),
        None,
    )?;
    let stale_hits = store.query_lexical_candidates("/proj", "neverindexstale")?;
    let ambig_hits = store.query_lexical_candidates("/proj", "neverindexambig")?;
    let alpha = store
        .load_skill_record("/proj", "alpha")?
        .ok_or("missing alpha")?;

    // Assert
    assert_eq!(summary.active_aliases, 0);
    assert_eq!(summary.quarantined_aliases.len(), 2);
    assert!(stale_hits.is_empty());
    assert!(ambig_hits.is_empty());
    assert_eq!(alpha.governance.overlay_status, OverlayStatus::Quarantined);
    Ok(())
}

#[test]
fn resource_only_update_keeps_text_digest_alias_valid_and_rollback_restores_overlay() -> TestResult
{
    // Arrange
    let (dir, store, clock) = database()?;
    let root_dir = dir.path().join("global");
    write_custom_skill(&root_dir, "doc-gen", "Doc", "Generate docs", "docs", "body")?;
    fs::create_dir_all(root_dir.join("doc-gen/references"))?;
    fs::write(root_dir.join("doc-gen/references/ref.md"), "v1 resource")?;
    let root = retrieval_root(&root_dir, RootKind::Global, "global", 10, None)?;
    let fs_port = ContainedLibraryFs::new([root.clone()], dir.path().join("backups"))?
        .with_cache_dir(dir.path().join("cache"))?;
    let overlay_store = CentralAliasOverlayStore::new(
        dir.path().join("config/aliases.toml"),
        dir.path().join("backups"),
        dir.path().join("cache"),
    )?;
    let deps = AliasesDeps {
        overlay: &overlay_store,
        fs: &fs_port,
        store: &store,
        clock: clock.as_ref(),
        overlay_enabled: true,
    };
    let input = AliasUpsertInput {
        namespace: "global".into(),
        skill_id: "doc-gen".into(),
        aliases: vec!["resourcetestalias".into()],
        roles: Vec::new(),
        domain: Some("docs".into()),
        expected_text_digest: None,
        evidence_status: EvidenceStatus::OperatorReviewedUntested,
        pins: EvidencePins::default(),
    };
    let plan = plan_alias_upsert(&deps, std::slice::from_ref(&root), &input)?;
    let applied = apply_alias_upsert(
        &deps,
        std::slice::from_ref(&root),
        &input,
        &AliasApplyGuard {
            plan_id: plan.plan_id,
            expected_sha256: plan.pre_image_sha256,
            confirm_maintenance: true,
        },
    )?;
    let fp_before = store
        .load_skill_record("/proj", "doc-gen")?
        .ok_or("missing doc-gen")?
        .key
        .version_hash;

    // Act: mutate only a resource file, reindex with overlay, then roll back overlay
    fs::write(root_dir.join("doc-gen/references/ref.md"), "v2 resource")?;
    let overlay_file = overlay_store.read_overlay()?.parsed;
    let reindexed = index_library_with_overlay(
        &IndexDeps {
            store: &store,
            fs: &fs_port,
        },
        std::slice::from_ref(&root),
        Some(&overlay_file),
        None,
    )?;
    let fp_after = store
        .load_skill_record("/proj", "doc-gen")?
        .ok_or("missing doc-gen after resource change")?
        .key
        .version_hash;
    let rolled = rollback_alias_overlay(
        &deps,
        std::slice::from_ref(&root),
        Some(&applied.backup_id),
        true,
    )?;
    let after_rollback_hits = store.query_lexical_candidates("/proj", "resourcetestalias")?;

    // Assert
    assert_ne!(fp_before, fp_after);
    assert_eq!(reindexed.active_aliases, 1);
    assert!(reindexed.quarantined_aliases.is_empty());
    assert_eq!(rolled.as_ref().map(|r| r.applied), Some(true));
    assert!(after_rollback_hits.is_empty());
    Ok(())
}
