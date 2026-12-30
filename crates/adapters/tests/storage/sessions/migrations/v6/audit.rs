use std::fs;

use rusqlite::Connection;
use skill_issue_adapters::library_fs::ContainedLibraryFs;
use skill_issue_application::{
    library::{AuditDeps, IndexDeps, audit_library, index_library_with_overlay},
    ports::{
        AliasOverlayStorePort, LibraryFsPort, LocalReplayAttestation, RootKind, ScopedSkillRoot,
        StateStorePort,
    },
};
use skill_issue_domain::{
    governance::{
        EffectiveEvidenceStatus, LiveSkillDigest, STAGE1_RULES_PREIMAGE, canonical_corpus_payload,
        canonical_entry_alias_payload,
    },
    session::{HarnessNamespace, ScopeKey, SessionRef},
};

use super::super::super::{
    TestResult,
    catalog::{retrieval_root, write_custom_skill},
    database,
};
use super::overlay::{overlay_store_at, setup_single_skill};

fn open_global_fs(
    dir: &tempfile::TempDir,
    root_dir: &std::path::Path,
) -> TestResult<(ScopedSkillRoot, ContainedLibraryFs)> {
    let root = retrieval_root(root_dir, RootKind::Global, "global", 10, None)?;
    let fs_port = ContainedLibraryFs::new([root.clone()], dir.path().join("backups"))?
        .with_cache_dir(dir.path().join("cache"))?;
    Ok((root, fs_port))
}

#[test]
fn invalid_optional_facets_preserve_scoped_winner_set_and_lexical_ranking() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let root_dir = dir.path().join("global");
    fs::create_dir_all(root_dir.join("alpha"))?;
    fs::create_dir_all(root_dir.join("beta"))?;
    fs::write(
        root_dir.join("alpha/SKILL.md"),
        "---\nname: alpha\ndescription: Postgres query tuning\nkeywords: [postgres, query]\n---\nalpha\n",
    )?;
    fs::write(
        root_dir.join("beta/SKILL.md"),
        "---\nname: beta\ndescription: Postgres query guide\nkeywords: [postgres]\n---\nbeta\n",
    )?;
    let (root, fs_port) = open_global_fs(&dir, &root_dir)?;
    let deps = IndexDeps {
        store: &store,
        fs: &fs_port,
    };
    index_library_with_overlay(&deps, std::slice::from_ref(&root), None, None)?;
    let before_winners: Vec<_> = store
        .list_visible_winners("/proj")?
        .into_iter()
        .map(|r| r.key.skill_id)
        .collect();
    let before_rank: Vec<_> = store
        .query_lexical_candidates("/proj", "postgres query")?
        .into_iter()
        .map(|h| h.record.key.skill_id)
        .collect();

    // Act
    fs::write(
        root_dir.join("alpha/SKILL.md"),
        "---\nname: alpha\ndescription: Postgres query tuning\nkeywords: [postgres, query]\nroles: [r1, r2, r3, r4, r5, r6, r7, r8, r9]\ndomain: [bad]\n---\nalpha\n",
    )?;
    index_library_with_overlay(&deps, std::slice::from_ref(&root), None, None)?;
    let after_winners: Vec<_> = store
        .list_visible_winners("/proj")?
        .into_iter()
        .map(|r| r.key.skill_id)
        .collect();
    let after_rank: Vec<_> = store
        .query_lexical_candidates("/proj", "postgres query")?
        .into_iter()
        .map(|h| h.record.key.skill_id)
        .collect();

    // Assert
    assert_eq!(after_winners, before_winners);
    assert_eq!(after_rank, before_rank);
    Ok(())
}

fn build_verified_overlay_and_attestation(
    fs_port: &ContainedLibraryFs,
    digest: &str,
) -> (LocalReplayAttestation, String) {
    let corpus_digest = format!(
        "sha256:{}",
        fs_port.sha256_hex(&canonical_corpus_payload(&[LiveSkillDigest {
            scope_root_id: "global".into(),
            skill_id: "tool".into(),
            text_digest: digest.to_owned(),
        }]))
    );
    let rules_digest = format!("sha256:{}", fs_port.sha256_hex(STAGE1_RULES_PREIMAGE));
    let alias_digest = format!(
        "sha256:{}",
        fs_port.sha256_hex(&canonical_entry_alias_payload(&["replayedalias".into()]))
    );
    let test_set_digest = format!("sha256:{}", "e".repeat(64));
    let raw = format!(
        "schema_version = 1\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"tool\"\nexpected_text_digest = \"{digest}\"\naliases = [\"replayedalias\"]\nevidence_status = \"local_replay_verified\"\napproved_at_ms = 500\ncorpus_digest = \"{corpus_digest}\"\nrules_digest = \"{rules_digest}\"\nalias_digest = \"{alias_digest}\"\ntest_set_digest = \"{test_set_digest}\"\n"
    );
    let att = LocalReplayAttestation {
        corpus_digest,
        rules_digest,
        alias_digest,
        test_set_digest,
        attested_at_ms: 500,
    };
    (att, raw)
}

#[test]
fn live_replay_attestation_verifies_and_invalidates_on_corpus_drift_in_sqlite() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let (root, fs_port, digest) = setup_single_skill(&dir, &store)?;
    let (mut attestation, raw) = build_verified_overlay_and_attestation(&fs_port, &digest);
    let overlay_path = dir.path().join("config/aliases.toml");
    fs::create_dir_all(dir.path().join("config"))?;
    fs::write(&overlay_path, raw)?;
    let parsed = overlay_store_at(&dir, &overlay_path)?
        .read_overlay()?
        .parsed;
    let idx = IndexDeps {
        store: &store,
        fs: &fs_port,
    };
    attestation.alias_digest =
        index_library_with_overlay(&idx, std::slice::from_ref(&root), Some(&parsed), None)?
            .alias_set_digest;
    store.save_local_replay_attestation(&attestation)?;
    let live_att = store.load_local_replay_attestation()?;

    // Act
    index_library_with_overlay(
        &idx,
        std::slice::from_ref(&root),
        Some(&parsed),
        live_att.as_ref(),
    )?;
    let verified = store
        .load_skill_record("/proj", "tool")?
        .ok_or("missing tool")?
        .governance
        .evidence_status;
    write_custom_skill(
        &dir.path().join("global"),
        "other",
        "Other",
        "Other desc",
        "other",
        "body",
    )?;
    index_library_with_overlay(
        &idx,
        std::slice::from_ref(&root),
        Some(&parsed),
        live_att.as_ref(),
    )?;
    let stale = store
        .load_skill_record("/proj", "tool")?
        .ok_or("missing tool after drift")?
        .governance
        .evidence_status;

    // Assert
    assert_eq!(verified, Some(EffectiveEvidenceStatus::LocalReplayVerified));
    assert_eq!(stale, Some(EffectiveEvidenceStatus::StaleUnverified));
    Ok(())
}

fn insert_session_row(
    db: &Connection,
    host: &str,
    generation: u64,
    via: Option<&str>,
) -> TestResult {
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj"),
        host,
    )?;
    let pk = skill_issue_adapters::sqlite_store::session_primary_key(&session.key);
    db.execute(
        "INSERT INTO sessions(session_pk, harness_id, host_session_id, project_key, worktree_path,
            context_generation, created_at_ms, updated_at_ms)
         VALUES (?1, '\"Codex\"', ?2, '/proj', '/proj', ?3, 1, 1)",
        rusqlite::params![pk, format!("{{\"Root\":\"{host}\"}}"), generation],
    )?;
    if let Some(channel) = via {
        db.execute(
            "INSERT INTO session_skill_states(session_pk, scope_root_id, skill_id, content_fingerprint,
                context_generation, delivery_state, delivered_via, updated_at_ms)
             VALUES (?1, 'global', 'tool', 'fp', ?2, 'delivered', ?3, 2)",
            rusqlite::params![pk, generation, channel],
        )?;
    }
    Ok(())
}

#[test]
fn governance_observations_group_by_capability_and_generation_preserving_session_identity()
-> TestResult {
    // Arrange
    let (_dir, store, _clock) = database()?;
    let raw_db = Connection::open(store.path())?;
    insert_session_row(&raw_db, "s1", 1, Some("mcp"))?;
    insert_session_row(&raw_db, "s2", 1, Some("mcp"))?;
    insert_session_row(&raw_db, "s3", 2, Some("mcp"))?;

    // Act
    let obs = store.load_governance_observations(Some("/proj"))?;

    // Assert
    assert_eq!(obs.len(), 2);
    assert_eq!(obs[0].capability, "mcp");
    assert_eq!(obs[0].context_generation, 1);
    assert_eq!(obs[0].session_count, 2);
    assert_eq!(obs[0].bindings.delivered, 2);
    assert_eq!(obs[1].capability, "mcp");
    assert_eq!(obs[1].context_generation, 2);
    assert_eq!(obs[1].session_count, 1);
    assert_eq!(obs[1].bindings.delivered, 1);
    Ok(())
}

fn index_and_audit_keywordless_vendor(
    expected_digest: Option<&str>,
) -> TestResult<(usize, usize, usize)> {
    let (dir, store, _clock) = database()?;
    let root_dir = dir.path().join("global");
    fs::create_dir_all(root_dir.join("vendor"))?;
    fs::write(
        root_dir.join("vendor/SKILL.md"),
        "---\nname: vendor\ndescription: Read-only vendor skill\n---\nBody\n",
    )?;
    let (root, fs_port) = open_global_fs(&dir, &root_dir)?;
    let idx = IndexDeps {
        store: &store,
        fs: &fs_port,
    };
    let roots = std::slice::from_ref(&root);
    index_library_with_overlay(&idx, roots, None, None)?;
    let digest = match expected_digest {
        Some(explicit) => explicit.to_owned(),
        None => {
            store
                .load_skill_record("/proj", "vendor")?
                .ok_or("missing vendor")?
                .digest
        }
    };
    let overlay_path = dir.path().join("config/aliases.toml");
    fs::create_dir_all(dir.path().join("config"))?;
    let raw = format!(
        "schema_version = 1\n\n[[entries]]\nnamespace = \"global\"\nskill_id = \"vendor\"\nexpected_text_digest = \"{digest}\"\naliases = [\"vendor-kw\"]\nevidence_status = \"operator_reviewed_untested\"\napproved_at_ms = 100\n"
    );
    fs::write(&overlay_path, raw)?;
    let overlay_store = overlay_store_at(&dir, &overlay_path)?;
    let parsed = overlay_store.read_overlay()?.parsed;
    let summary = index_library_with_overlay(&idx, roots, Some(&parsed), None)?;
    let audit = audit_library(
        &AuditDeps {
            store: &store,
            fs: &fs_port,
            overlay: Some(&overlay_store),
        },
        roots,
        "/proj",
        true,
    )?;
    let missing_kw = audit
        .hygiene
        .by_code
        .iter()
        .find(|group| group.code == skill_issue_domain::safety::SkillIssueCode::MissingKeywords)
        .map_or(0, |group| group.total_count);
    Ok((summary.issue_count, audit.facets.healthy_skills, missing_kw))
}

#[test]
fn active_overlay_aliases_satisfy_missing_keywords_in_index_and_audit() -> TestResult {
    // Arrange & Act
    let observed = index_and_audit_keywordless_vendor(None)?;

    // Assert
    assert_eq!(observed, (0, 1, 0));
    Ok(())
}

#[test]
fn quarantined_overlay_entry_retains_missing_keywords_warning() -> TestResult {
    // Arrange
    let stale_digest = format!("sha256:{}", "0".repeat(64));

    // Act
    let observed = index_and_audit_keywordless_vendor(Some(&stale_digest))?;

    // Assert
    assert_eq!(observed, (1, 0, 1));
    Ok(())
}
