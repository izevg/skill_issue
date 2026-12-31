//! Round 2 regression tests for mixed project-scope eviction, raw-vs-FTS analyzer isolation,
//! legacy bilingual synonym parity, and production concept deduplication.

mod matching;
mod surface;

use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{RetrievalSkill, RootKind, StateStorePort};
use skill_issue_application::scoring::key_builder::{
    DualStage1Query, score_lexical_candidates_at_revision_with_arms,
};
use skill_issue_domain::retrieval::{
    RetrievalArmConfig, ShortlistOutcome, Stage1Mode, select_shortlist,
};

use super::{TestResult, open_temp_store, publish_roots, root_descriptor, write_skill_md};

fn seed_quartz(global_dir: &std::path::Path) -> TestResult {
    for idx in 0..65_usize {
        write_skill_md(
            global_dir,
            &format!("lex-{idx:02}"),
            "Quartz Guide",
            "Quartz lexical guide",
            &["quartz"],
            "Contains quartz surface token.",
        )?;
    }
    Ok(())
}

fn open_mixed_project_and_global_store()
-> TestResult<(tempfile::TempDir, SqliteStore, u64, Vec<RetrievalSkill>)> {
    let (dir, store, _) = open_temp_store()?;
    let global_dir = dir.path().join("global");
    let project_dir = dir.path().join("project");
    seed_quartz(&global_dir)?;
    write_skill_md(
        &global_dir,
        "global-postgres",
        "PostgreSQL Guide",
        "PostgreSQL indexing and vacuuming",
        &["postgresql"],
        "Manage PostgreSQL cluster internals.",
    )?;
    write_skill_md(
        &project_dir,
        "project-docker",
        "Container Guide",
        "Containers and containerize",
        &["containers"],
        "Container.",
    )?;
    let global = root_descriptor(&global_dir, RootKind::Global, "global", 10, None)?;
    let project = root_descriptor(
        &project_dir,
        RootKind::Project,
        "project:/proj",
        100,
        Some("/proj"),
    )?;
    let rev = publish_roots(&store, dir.path(), &[global, project])?;
    let (_, eligible) = store.list_eligible_skills_with_revision("/proj")?;
    Ok((dir, store, rev, eligible))
}

#[test]
fn project_scope_concept_only_candidate_never_evicts_global_lexical_winner_at_k64() -> TestResult {
    // Arrange
    let (_dir, store, rev, eligible) = open_mixed_project_and_global_store()?;
    let query = "quartz докер";

    // Act
    let base_scored = score_lexical_candidates_at_revision_with_arms(
        &store,
        "/proj",
        DualStage1Query {
            raw: query,
            fts: query,
            pull_scope: false,
            arms: RetrievalArmConfig::baseline(),
        },
        &eligible,
        rev,
    )?;
    let def_scored = score_lexical_candidates_at_revision_with_arms(
        &store,
        "/proj",
        DualStage1Query {
            raw: query,
            fts: query,
            pull_scope: false,
            arms: RetrievalArmConfig::phase2_default(),
        },
        &eligible,
        rev,
    )?;
    let ShortlistOutcome::Shortlisted(base_items) =
        select_shortlist(query, &base_scored, 64, Stage1Mode::OnlineSemantic)
    else {
        return Err("expected baseline Shortlisted".into());
    };
    let ShortlistOutcome::Shortlisted(def_items) =
        select_shortlist(query, &def_scored, 64, Stage1Mode::OnlineSemantic)
    else {
        return Err("expected default Shortlisted".into());
    };
    let base_ids: Vec<&str> = base_items.iter().map(|c| c.skill_id.as_str()).collect();
    let def_ids: Vec<&str> = def_items.iter().map(|c| c.skill_id.as_str()).collect();

    // Assert
    assert_eq!(base_ids.len(), 64);
    assert_eq!(def_ids, base_ids);
    assert!(def_ids.contains(&"lex-63"));
    assert!(!def_ids.contains(&"project-docker"));
    assert!(def_items.iter().all(|c| c.is_lexical_winner));
    Ok(())
}

#[test]
fn weak_touch_tags_in_fts_never_generate_phase2_concept_admissions_above_64() -> TestResult {
    // Arrange
    let (_dir, store, rev, eligible) = open_mixed_project_and_global_store()?;

    // Act
    let scored = score_lexical_candidates_at_revision_with_arms(
        &store,
        "/proj",
        DualStage1Query {
            raw: "other",
            fts: "other sql",
            pull_scope: false,
            arms: RetrievalArmConfig::phase2_default(),
        },
        &eligible,
        rev,
    )?;
    let outcome = select_shortlist("other sql", &scored, 64, Stage1Mode::OnlineSemantic);

    // Assert
    assert_eq!(outcome, ShortlistOutcome::EmptyLexical);
    Ok(())
}

const TRANSLATIONS: &[(&str, &str)] = &[
    ("тест", "test"),
    ("раст", "rust"),
    ("ошибка", "error"),
    ("база", "database"),
    ("миграция", "migration"),
    ("докер", "docker"),
    ("контейнер", "container"),
    ("документ", "docx"),
];

fn seed_translations(root: &std::path::Path) -> TestResult {
    for &(ru, en) in TRANSLATIONS {
        write_skill_md(root, &format!("ru-{en}"), ru, ru, &[], ru)?;
        write_skill_md(root, &format!("en-{en}"), en, en, &[], en)?;
    }
    Ok(())
}

fn translated_evidence(
    store: &SqliteStore,
    query: &str,
    target: &str,
) -> TestResult<skill_issue_domain::retrieval::LexicalEvidence> {
    store
        .query_lexical_candidates("/proj", query)?
        .into_iter()
        .find(|hit| hit.record.key.skill_id == target)
        .map(|hit| hit.evidence)
        .ok_or_else(|| format!("missing translation {query} -> {target}").into())
}

#[test]
fn unambiguous_legacy_ru_en_synonyms_work_bidirectionally_under_default_arms() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    seed_translations(&root)?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;

    // Act
    let translated = TRANSLATIONS
        .iter()
        .flat_map(|&(ru, en)| {
            [
                translated_evidence(&store, ru, &format!("en-{en}")),
                translated_evidence(&store, en, &format!("ru-{en}")),
            ]
        })
        .collect::<TestResult<Vec<_>>>()?;

    // Assert
    assert_eq!(translated.len(), 2 * TRANSLATIONS.len());
    assert!(
        translated
            .iter()
            .all(|hit| hit.bm25 < 0.0 && hit.concept_signal_bps == 0)
    );
    Ok(())
}

#[test]
fn ambiguous_table_translation_needs_context_in_both_directions() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(
        &root,
        "schedule",
        "Таблица",
        "Расписание",
        &[],
        "Расписание",
    )?;
    write_skill_md(&root, "sheet", "XLSX", "Workbook", &[], "Workbook")?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;

    // Act
    let ru = store.query_lexical_candidates("/proj", "таблица")?;
    let en = store.query_lexical_candidates("/proj", "xlsx")?;
    let contextual = translated_evidence(&store, "таблица формула", "sheet")?;

    // Assert
    assert_eq!(ru.len(), 1);
    assert_eq!(ru[0].record.key.skill_id, "schedule");
    assert_eq!(en.len(), 1);
    assert_eq!(en[0].record.key.skill_id, "sheet");
    assert_eq!(contextual.bm25, 0.0);
    assert_eq!(contextual.concept_signal_bps, 2_200);
    Ok(())
}

#[test]
fn production_concept_dedup_prevents_double_counting_literal_alias_and_stem_overlap() -> TestResult
{
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(
        &root,
        "k8s-rollout",
        "K8s Rollout",
        "Rolling k8s deployment and schema migration",
        &["k8s", "migration"],
        "Monitor k8s pods and migration jobs.",
    )?;
    write_skill_md(
        &root,
        "ru-k8s",
        "Кубернетес",
        "Управление кластером кубернетес",
        &["кубернетес"],
        "Настройка подов кубернетес.",
    )?;
    write_skill_md(
        &root,
        "alias-only-k8s",
        "Cluster Ops",
        "Orchestrate service workloads",
        &["k8s"],
        "Workload orchestration steps.",
    )?;
    write_skill_md(
        &root,
        "stem-mig",
        "Schema Migrating",
        "Migrating relational tables safely with Alembic",
        &["migrating"],
        "Steps for migrating database schemas.",
    )?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;

    // Act
    let k8s_only = store.query_lexical_candidates("/proj", "k8s")?;
    let k8s_plus_ru = store.query_lexical_candidates("/proj", "k8s мигрировать")?;
    let stem_overlap = store.query_lexical_candidates_with_arms(
        "/proj",
        "migrations",
        RetrievalArmConfig::all(),
    )?;

    // Assert
    let lit_hit = k8s_only
        .iter()
        .find(|h| h.record.key.skill_id == "k8s-rollout")
        .ok_or("missing k8s-rollout")?;
    let alias_hit = k8s_only
        .iter()
        .find(|h| h.record.key.skill_id == "alias-only-k8s")
        .ok_or("missing alias-only-k8s")?;
    let cross_hit = k8s_only
        .iter()
        .find(|h| h.record.key.skill_id == "ru-k8s")
        .ok_or("missing ru-k8s")?;
    let multi_hit = k8s_plus_ru
        .iter()
        .find(|h| h.record.key.skill_id == "k8s-rollout")
        .ok_or("missing multi-concept k8s-rollout")?;
    let stem_hit = stem_overlap
        .iter()
        .find(|h| h.record.key.skill_id == "stem-mig")
        .ok_or("missing stem-mig")?;
    assert!(lit_hit.evidence.bm25 < 0.0);
    assert_eq!(lit_hit.evidence.concept_signal_bps, 0);
    assert!(alias_hit.evidence.bm25 < 0.0);
    assert_eq!(alias_hit.evidence.concept_signal_bps, 0);
    assert_eq!(cross_hit.evidence.bm25, 0.0);
    assert_eq!(cross_hit.evidence.concept_signal_bps, 2_200);
    assert_eq!(multi_hit.evidence.concept_signal_bps, 2_200);
    assert!(stem_hit.evidence.bm25 < 0.0);
    assert_eq!(stem_hit.evidence.concept_signal_bps, 0);
    Ok(())
}
