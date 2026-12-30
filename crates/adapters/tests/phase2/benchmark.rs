//! Real production-adapter paired EN/RU holdout ablation, scale matrix, shadowing,
//! pull-scope, and session-control verification tests.

use std::path::Path;
use std::time::Instant;

use skill_issue_adapters::sqlite_store::{
    ControlAction, ControlRequest, SkillToggle, SqliteStore, session_primary_key,
};
use skill_issue_application::ports::{
    LifecycleTransition, RootKind, SessionEventMeta, StateStorePort,
};
use skill_issue_application::scoring::key_builder::{
    is_lexical_pull_eligible, is_semantic_eligible,
};
use skill_issue_domain::retrieval::{RetrievalArmConfig, Stage1Mode};
use skill_issue_domain::session::{HarnessNamespace, ScopeKey, SessionRef};

use super::eval::{
    HOLDOUT_JSON, HoldoutFixture, ScopeIndex, build_ablation_reports, capture_baseline_cuts,
    seed_scaled_catalog,
};
use super::{TestResult, open_temp_store, publish_roots, root_descriptor, write_skill_md};

fn publish_scale_catalog(
    store: &SqliteStore,
    base: &Path,
    fixture: &HoldoutFixture,
    size: usize,
) -> TestResult<u64> {
    let global_dir = base.join(format!("global-{size}"));
    let project_dir = base.join(format!("project-{size}"));
    let hidden_dir = base.join(format!("hidden-{size}"));
    seed_scaled_catalog(&global_dir, &fixture.catalog, size)?;
    write_skill_md(
        &project_dir,
        "sql-migrations",
        "Project SQL Migrations",
        "Project-local PostgreSQL schema migration playbook",
        &["sql", "postgres", "migration"],
        "Project-specific reversible PostgreSQL migration steps.",
    )?;
    write_skill_md(
        &project_dir,
        "pull-only-blank",
        "Blank Pull K8s",
        "",
        &["k8s"],
        "Pull-only k8s checklist with blank description.",
    )?;
    write_skill_md(
        &hidden_dir,
        "sql-migrations",
        "Foreign Override",
        "Hidden foreign project migration skill",
        &["migration", "postgres"],
        "Foreign hidden body",
    )?;
    let global = root_descriptor(&global_dir, RootKind::Global, "global", 10, None)?;
    let project = root_descriptor(
        &project_dir,
        RootKind::Project,
        "project:/proj",
        100,
        Some("/proj"),
    )?;
    let hidden = root_descriptor(
        &hidden_dir,
        RootKind::Project,
        "project:other",
        100,
        Some("/other-project"),
    )?;
    publish_roots(store, base, &[global, project, hidden])
}

fn run_scale_probe(
    fixture: &HoldoutFixture,
    size: usize,
) -> TestResult<Vec<(usize, usize, bool, bool)>> {
    let (dir, store, _) = open_temp_store()?;
    let rev = publish_scale_catalog(&store, dir.path(), fixture, size)?;
    let (_, online_eligible) = store.list_eligible_skills_with_revision("/proj")?;
    let (_, pull_eligible) = store.list_pull_skills_with_revision("/proj")?;
    let online_idx = ScopeIndex {
        store: &store,
        eligible: &online_eligible,
        rev,
    };
    let pull_idx = ScopeIndex {
        store: &store,
        eligible: &pull_eligible,
        rev,
    };
    let ru_query = "Как спланировать обратимую миграцию схемы для базы данных постгрес?";
    let t0 = Instant::now();
    let mut caps = Vec::new();
    for cap in [1_usize, 16, 64, 128] {
        let hits = online_idx.rank_scoped(
            ru_query,
            RetrievalArmConfig::phase2_default(),
            Stage1Mode::OnlineSemantic,
            cap,
            false,
        )?;
        let proj = hits
            .iter()
            .any(|(r, id)| r == "project:/proj" && id == "sql-migrations");
        let shadowed = hits
            .iter()
            .all(|(r, id)| !(r == "global" && id == "sql-migrations"));
        caps.push((cap, hits.len(), proj, shadowed));
    }
    let pull_blank = pull_idx.rank_scoped(
        "k8s",
        RetrievalArmConfig::phase2_default(),
        Stage1Mode::LexicalPull { limit: 16 },
        16,
        true,
    )?;
    let online_blank = online_idx.rank_scoped(
        "k8s",
        RetrievalArmConfig::phase2_default(),
        Stage1Mode::OnlineSemantic,
        64,
        false,
    )?;
    assert!(
        pull_blank
            .iter()
            .any(|(r, id)| r == "project:/proj" && id == "pull-only-blank")
    );
    assert!(online_blank.iter().all(|(_, id)| id != "pull-only-blank"));
    eprintln!(
        "PHASE2_SCALE size={size} online_eligible={} pull_eligible={} caps={caps:?} warm_4cap_us={}",
        online_eligible.len(),
        pull_eligible.len(),
        t0.elapsed().as_micros()
    );
    Ok(caps)
}

fn open_fixture_158() -> TestResult<(HoldoutFixture, tempfile::TempDir, SqliteStore, u64)> {
    let fixture: HoldoutFixture = serde_json::from_str(HOLDOUT_JSON)?;
    let (dir, store, _) = open_temp_store()?;
    let root_dir = dir.path().join("global-158");
    seed_scaled_catalog(&root_dir, &fixture.catalog, 158)?;
    let global = root_descriptor(&root_dir, RootKind::Global, "global", 10, None)?;
    let rev = publish_roots(&store, dir.path(), &[global])?;
    Ok((fixture, dir, store, rev))
}

#[test]
fn paired_en_ru_holdout_ablation_meets_locked_gates_at_158_winners() -> TestResult {
    // Arrange
    let (fixture, _dir, store, rev) = open_fixture_158()?;
    let (_, eligible) = store.list_eligible_skills_with_revision("/proj")?;
    let idx = ScopeIndex {
        store: &store,
        eligible: &eligible,
        rev,
    };
    let baseline_cuts = capture_baseline_cuts(&idx, &fixture)?;

    // Act
    let reports = build_ablation_reports(&idx, &fixture, &baseline_cuts)?;
    let base = reports.get("baseline").ok_or("missing baseline")?;
    let promoted = reports.get("promoted_default").ok_or("missing promoted")?;
    let morph = reports.get("+morphology").ok_or("missing +morphology")?;

    // Assert
    assert!(promoted.ru_en_gap <= 0.50 * base.ru_en_gap);
    assert!(promoted.en_recall_at_5 >= base.en_recall_at_5 - 0.01);
    assert!(promoted.grounded_en_recall_at_m >= 0.98);
    assert!(promoted.grounded_ru_recall_at_m >= 0.98);
    assert!(promoted.baseline_en_retention_at_m >= 0.98);
    assert!(promoted.baseline_ru_retention_at_m >= 0.98);
    assert!(promoted.hard_neg_false_rate <= base.hard_neg_false_rate);
    assert!(promoted.no_skill_false_rate <= base.no_skill_false_rate);
    assert_eq!(promoted.displaced_en, 0);
    assert_eq!(promoted.displaced_ru, 0);
    assert!(morph.no_skill_false_rate > base.no_skill_false_rate);
    assert!(!RetrievalArmConfig::phase2_default().morphology);
    Ok(())
}

#[test]
fn scale_64_passes_all_eligible_winners_through_regardless_of_cap() -> TestResult {
    // Arrange
    let fixture: HoldoutFixture = serde_json::from_str(HOLDOUT_JSON)?;

    // Act
    let caps = run_scale_probe(&fixture, 64)?;

    // Assert
    assert_eq!(
        caps,
        [
            (1, 64, true, true),
            (16, 64, true, true),
            (64, 64, true, true),
            (128, 64, true, true)
        ]
    );
    Ok(())
}

#[test]
fn scale_65_158_1000_preserve_cutoff_caps_shadowing_and_pull_scope() -> TestResult {
    // Arrange
    let fixture: HoldoutFixture = serde_json::from_str(HOLDOUT_JSON)?;

    // Act
    let (c65, c158, c1000) = (
        run_scale_probe(&fixture, 65)?,
        run_scale_probe(&fixture, 158)?,
        run_scale_probe(&fixture, 1_000)?,
    );

    // Assert
    assert!(
        c65.iter()
            .all(|(cap, len, proj, shadowed)| *len <= *cap && *proj && *shadowed)
    );
    assert!(
        c158.iter()
            .all(|(cap, len, proj, shadowed)| *len <= *cap && *proj && *shadowed)
    );
    assert!(
        c1000
            .iter()
            .all(|(cap, len, proj, shadowed)| *len <= *cap && *proj && *shadowed)
    );
    Ok(())
}

#[test]
fn session_mute_control_suppresses_muted_winner_under_phase2_online_and_pull_scopes() -> TestResult
{
    // Arrange
    let (_fixture, _dir, store, rev) = open_fixture_158()?;
    let session = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/proj", "/proj"),
        "sess-mute-phase2",
    )?;
    store.apply_lifecycle(&LifecycleTransition::Start(SessionEventMeta {
        session: session.clone(),
        source_id: "start-mute".into(),
        event_ts_ms: 1_700_000_000_000,
    }))?;
    let resp = store.apply_ui_control(&ControlRequest {
        principal: "test-ui",
        key: "mute-sql-migrations",
        action: ControlAction::Toggle(SkillToggle {
            session_pk: session_primary_key(&session.key),
            root: "global".into(),
            skill: "sql-migrations".into(),
            expected_generation: 1,
            pin: false,
            enabled: true,
        }),
    })?;
    let session_skills = store.list_session_skills_at_revision(&session, rev)?;
    let online_eligible: Vec<_> = session_skills
        .iter()
        .filter(|r| is_semantic_eligible(r))
        .cloned()
        .collect();
    let pull_eligible: Vec<_> = session_skills
        .iter()
        .filter(|r| is_lexical_pull_eligible(r))
        .cloned()
        .collect();
    let online_idx = ScopeIndex {
        store: &store,
        eligible: &online_eligible,
        rev,
    };
    let pull_idx = ScopeIndex {
        store: &store,
        eligible: &pull_eligible,
        rev,
    };

    // Act
    let online_hits = online_idx.rank_scoped(
        "миграция схемы postgres",
        RetrievalArmConfig::phase2_default(),
        Stage1Mode::OnlineSemantic,
        64,
        false,
    )?;
    let pull_hits = pull_idx.rank_scoped(
        "миграция схемы postgres",
        RetrievalArmConfig::phase2_default(),
        Stage1Mode::LexicalPull { limit: 16 },
        16,
        true,
    )?;

    // Assert
    assert_eq!(resp.status, 200);
    assert!(online_hits.iter().all(|(_, id)| id != "sql-migrations"));
    assert!(pull_hits.iter().all(|(_, id)| id != "sql-migrations"));
    Ok(())
}
