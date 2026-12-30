//! Verify BM25 membership and per-concept credit through the published SQLite index.

use skill_issue_application::ports::{LexicalCandidateHit, RootKind, StateStorePort};
use skill_issue_domain::retrieval::{LexicalEvidence, RetrievalArmConfig, Stage1Mode};

use super::seed_quartz;
use crate::eval::ScopeIndex;
use crate::{TestResult, open_temp_store, publish_roots, root_descriptor, write_skill_md};

fn evidence(hits: &[LexicalCandidateHit], id: &str) -> TestResult<LexicalEvidence> {
    hits.iter()
        .find(|hit| hit.record.key.skill_id == id)
        .map(|hit| hit.evidence)
        .ok_or_else(|| format!("missing {id}").into())
}

#[test]
fn translated_exact_and_prefix_hits_retain_legacy_bm25_without_concept_credit() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(&root, "guide", "Rust_guide", "Guide", &[], "Guide")?;
    write_skill_md(&root, "suite", "Testing", "Testing", &[], "Testing")?;
    write_skill_md(&root, "runner", "Testcontainers", "Runner", &[], "Runner")?;
    write_skill_md(&root, "errors", "Ошибками", "Ошибками", &[], "Ошибками")?;
    write_skill_md(&root, "failures", "Errors", "Errors", &[], "Errors")?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;
    let base = RetrievalArmConfig::baseline();

    // Act
    let testing = store.query_lexical_candidates("/proj", "тест")?;
    let rust = store.query_lexical_candidates("/proj", "раст")?;
    let errors = store.query_lexical_candidates("/proj", "ошибка")?;
    let reverse = store.query_lexical_candidates("/proj", "error")?;
    let legacy_testing = store.query_lexical_candidates_with_arms("/proj", "тест", base)?;
    let legacy_rust = store.query_lexical_candidates_with_arms("/proj", "раст", base)?;

    // Assert
    assert!(evidence(&testing, "suite")?.bm25 < 0.0);
    assert!(evidence(&testing, "runner")?.bm25 < 0.0);
    assert_eq!(testing, legacy_testing);
    assert!(evidence(&rust, "guide")?.bm25 < 0.0);
    assert_eq!(rust, legacy_rust);
    assert!(evidence(&errors, "failures")?.bm25 < 0.0);
    assert_eq!(evidence(&errors, "failures")?.concept_signal_bps, 0);
    assert!(evidence(&reverse, "errors")?.bm25 < 0.0);
    Ok(())
}

#[test]
fn bilingual_surface_winners_survive_a_saturated_scoped_cutoff_in_both_directions() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    seed_quartz(&root)?;
    write_skill_md(&root, "en", "Error", "Error", &[], "Error")?;
    write_skill_md(&root, "ru", "Ошибка", "Ошибка", &[], "Ошибка")?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    let rev = publish_roots(&store, dir.path(), &[global])?;
    let (_, eligible) = store.list_eligible_skills_with_revision("/proj")?;
    let index = ScopeIndex {
        store: &store,
        eligible: &eligible,
        rev,
    };
    let ranked =
        |query, arms| index.rank_scoped(query, arms, Stage1Mode::OnlineSemantic, 64, false);
    let base = RetrievalArmConfig::baseline();
    let default = RetrievalArmConfig::phase2_default();

    // Act
    let base_en = ranked("quartz error", base)?;
    let base_ru = ranked("quartz ошибка", base)?;
    let en = ranked("quartz error", default)?;
    let ru = ranked("quartz ошибка", default)?;

    // Assert
    assert_eq!(base_en.len(), 64);
    assert!(base_en.contains(&("global".into(), "en".into())));
    assert!(base_en.contains(&("global".into(), "ru".into())));
    assert_eq!(base_en, base_ru);
    assert_eq!(en, base_en);
    assert_eq!(ru, base_ru);
    Ok(())
}

#[test]
fn negated_sql_literals_are_absent_while_unrelated_literals_survive() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(&root, "db", "SQL", "SQL", &[], "SQL")?;
    write_skill_md(&root, "native", "C++", "C++", &[], "C++")?;
    write_skill_md(&root, "slug", "Ёж-модуль", "Guide", &[], "Guide")?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;

    // Act
    let en = store.query_lexical_candidates("/proj", "not SQL")?;
    let ru = store.query_lexical_candidates("/proj", "без SQL")?;
    let mixed_en = store.query_lexical_candidates("/proj", "not SQL, fix C++")?;
    let mixed_ru = store.query_lexical_candidates("/proj", "без SQL, исправь C++")?;
    let positive = store.query_lexical_candidates("/proj", "C++")?;
    let slug = store.query_lexical_candidates("/proj", "Ёж-модуль")?;
    let mixed_slug = store.query_lexical_candidates("/proj", "İ без SQL, Ёж-модуль")?;

    // Assert
    assert!(en.is_empty());
    assert!(ru.is_empty());
    assert_eq!(positive.len(), 1);
    assert_eq!(positive[0].record.key.skill_id, "native");
    assert_eq!(mixed_en, positive);
    assert_eq!(mixed_ru, positive);
    assert_eq!(slug.len(), 1);
    assert_eq!(mixed_slug, slug);
    Ok(())
}

#[test]
fn complete_phrases_suppress_only_their_own_concept_in_each_field() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(&root, "changes", "Code review", "Сборка", &[], "Diff")?;
    write_skill_md(
        &root,
        "automation",
        "GitHub Actions",
        "Ревью кода",
        &[],
        "Build",
    )?;
    write_skill_md(
        &root,
        "aliases",
        "Tools",
        "Tools",
        &["code review", "GitHub Actions"],
        "Tools",
    )?;
    write_skill_md(&root, "split", "Code", "Review", &[], "Ревью кода")?;
    write_skill_md(&root, "reverse", "Actions GitHub", "Сборка", &[], "Build")?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;

    // Act
    let reviews = store.query_lexical_candidates("/proj", "code review")?;
    let actions = store.query_lexical_candidates("/proj", "GitHub Actions")?;
    let mixed = store.query_lexical_candidates("/proj", "code review GitHub Actions")?;
    let alternate =
        store.query_lexical_candidates("/proj", "git code review workflow GitHub Actions")?;

    // Assert
    assert!(evidence(&reviews, "changes")?.bm25 < 0.0);
    assert_eq!(evidence(&reviews, "changes")?.concept_signal_bps, 0);
    assert!(evidence(&actions, "automation")?.bm25 < 0.0);
    assert_eq!(evidence(&actions, "automation")?.concept_signal_bps, 0);
    assert!(evidence(&mixed, "aliases")?.bm25 < 0.0);
    assert_eq!(evidence(&mixed, "aliases")?.concept_signal_bps, 0);
    assert_eq!(evidence(&alternate, "aliases")?.concept_signal_bps, 0);
    assert_eq!(evidence(&reviews, "automation")?.concept_signal_bps, 1_900);
    assert_eq!(evidence(&actions, "changes")?.concept_signal_bps, 1_800);
    assert_eq!(evidence(&mixed, "changes")?.concept_signal_bps, 1_800);
    assert_eq!(evidence(&mixed, "automation")?.concept_signal_bps, 1_900);
    assert_eq!(evidence(&reviews, "split")?.concept_signal_bps, 760);
    assert_eq!(evidence(&actions, "reverse")?.concept_signal_bps, 1_800);
    Ok(())
}
