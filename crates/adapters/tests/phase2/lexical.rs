//! Real SQLite WAL+FTS5 boundary tests for Phase 2 lexical primitives.

use skill_issue_adapters::lexical::Phase2LexicalAnalyzer;
use skill_issue_application::ports::{LexicalAnalyzerPort, RootKind, StateStorePort};
use skill_issue_application::scoring::key_builder::{
    DualStage1Query, score_lexical_candidates_at_revision_with_arms,
};
use skill_issue_domain::retrieval::{
    RetrievalArmConfig, ShortlistOutcome, Stage1Mode, is_natural_language_span,
    is_protected_code_literal, select_shortlist,
};

use super::{TestResult, open_temp_store, publish_roots, root_descriptor, write_skill_md};

#[test]
fn protected_literals_separate_cpp_from_csharp_and_rank_exact_flags_paths_slugs() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(
        &root,
        "cpp-guide",
        "C++ Guide",
        "Native C++ pointers and RAII",
        &["C++"],
        "Inspect C++ allocations in src/main.cpp",
    )?;
    write_skill_md(
        &root,
        "csharp-guide",
        "C# Guide",
        "Managed C# runtime and CLR",
        &["C#"],
        "Profile C# tasks",
    )?;
    write_skill_md(
        &root,
        "repair-cli",
        "Repair CLI",
        "Guarded repair using --apply and --json",
        &["--apply", "--json"],
        "Run repair --apply over t3.json and pdf-extract in src/main.rs for k8s SQLite noul",
    )?;
    write_skill_md(
        &root,
        "prose-apply",
        "Apply Prose",
        "Apply clear prose style",
        &["prose"],
        "Always apply plain wording when writing letters",
    )?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;
    let arms = RetrievalArmConfig::protected_literals_only();

    // Act
    let cpp_hits = store.query_lexical_candidates_with_arms("/proj", "C++", arms)?;
    let csharp_hits = store.query_lexical_candidates_with_arms("/proj", "C#", arms)?;
    let flag_hits = store.query_lexical_candidates_with_arms("/proj", "--apply", arms)?;
    let dotted_hits = store.query_lexical_candidates_with_arms("/proj", "t3.json", arms)?;
    let path_hits = store.query_lexical_candidates_with_arms("/proj", "src/main.rs", arms)?;
    let slug_hits = store.query_lexical_candidates_with_arms("/proj", "pdf-extract", arms)?;

    // Assert
    assert_eq!(cpp_hits.len(), 1);
    assert_eq!(cpp_hits[0].record.key.skill_id, "cpp-guide");
    assert_eq!(csharp_hits.len(), 1);
    assert_eq!(csharp_hits[0].record.key.skill_id, "csharp-guide");
    assert_eq!(flag_hits[0].record.key.skill_id, "repair-cli");
    assert_eq!(dotted_hits[0].record.key.skill_id, "repair-cli");
    assert_eq!(path_hits[0].record.key.skill_id, "repair-cli");
    assert_eq!(slug_hits[0].record.key.skill_id, "repair-cli");
    Ok(())
}

#[test]
fn word_boundary_aho_corasick_rejects_substrings_inside_unrelated_words() -> TestResult {
    // Arrange
    let analyzer = Phase2LexicalAnalyzer::try_new()?;
    let arms = RetrievalArmConfig::concepts_only();

    // Act
    let ru_protest = analyzer.analyze_query("мирный протест и аттестация и контекст", arms);
    let en_digital = analyzer.analyze_query("legitimate digital signature decision builder", arms);

    // Assert
    assert!(ru_protest.concept_hits.is_empty());
    assert!(en_digital.concept_hits.is_empty());
    Ok(())
}

#[test]
fn ambiguous_russian_table_disambiguates_sql_vs_spreadsheet_and_rejects_bare_use() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(
        &root,
        "sql-ops",
        "SQL Operations",
        "PostgreSQL database schema migration and SQL query indexes",
        &["sql", "postgres", "migration"],
        "Manage relational tables in PostgreSQL.",
    )?;
    write_skill_md(
        &root,
        "xlsx-ops",
        "Spreadsheet Operations",
        "Excel xlsx workbook formulas and CSV pivot spreadsheets",
        &["xlsx", "excel", "csv"],
        "Audit worksheet formulas in Excel.",
    )?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;
    let arms = RetrievalArmConfig::concepts_only();

    // Act
    let sql_hits = store.query_lexical_candidates_with_arms(
        "/proj",
        "добавь индекс в таблицу пользователей для sql запроса в базе",
        arms,
    )?;
    let sheet_hits = store.query_lexical_candidates_with_arms(
        "/proj",
        "исправь формулу в таблице на листе эксель",
        arms,
    )?;
    let bare_hits =
        store.query_lexical_candidates_with_arms("/proj", "обычная таблица расписания", arms)?;

    // Assert
    assert_eq!(sql_hits.len(), 1);
    assert_eq!(sql_hits[0].record.key.skill_id, "sql-ops");
    assert_eq!(sheet_hits.len(), 1);
    assert_eq!(sheet_hits[0].record.key.skill_id, "xlsx-ops");
    assert!(bare_hits.is_empty());
    Ok(())
}

#[test]
fn negative_cues_suppress_motion_concept_and_never_enter_positive_fts_tokens() -> TestResult {
    // Arrange
    let analyzer = Phase2LexicalAnalyzer::try_new()?;
    let arms = RetrievalArmConfig::concepts_only();

    // Act
    let en_neg = analyzer.analyze_query("disable animation on this dialog", arms);
    let ru_neg = analyzer.analyze_query("отключи анимацию для модалки", arms);
    let ru_pos = analyzer.analyze_query("настрой плавные переходы и анимацию", arms);

    // Assert
    assert!(en_neg.concept_hits.is_empty());
    assert!(ru_neg.concept_hits.is_empty());
    assert_eq!(ru_pos.concept_hits.len(), 1);
    assert_eq!(ru_pos.concept_hits[0].concept_id, "uimotion");
    Ok(())
}

#[test]
fn symmetric_en_ru_morphology_matches_inflections_and_preserves_code_literals() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(
        &root,
        "en-inflect",
        "Deployment Guide",
        "Deploying services cleanly",
        &["deploying"],
        "Steps for deploying microservices.",
    )?;
    write_skill_md(
        &root,
        "ru-inflect",
        "Миграции Схемы",
        "Безопасная миграция хранилища",
        &["миграция"],
        "Инструкция для миграции.",
    )?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;
    let arms = RetrievalArmConfig::morphology_only();

    // Act
    let en_hits = store.query_lexical_candidates_with_arms("/proj", "deployed", arms)?;
    let ru_hits = store.query_lexical_candidates_with_arms("/proj", "миграцию", arms)?;

    // Assert
    assert_eq!(en_hits.len(), 1);
    assert_eq!(en_hits[0].record.key.skill_id, "en-inflect");
    assert_eq!(ru_hits.len(), 1);
    assert_eq!(ru_hits[0].record.key.skill_id, "ru-inflect");
    assert!(is_protected_code_literal("git"));
    assert!(is_protected_code_literal("class"));
    assert!(is_protected_code_literal("use"));
    assert!(is_protected_code_literal("type"));
    assert!(!is_natural_language_span("git"));
    assert!(!is_natural_language_span("class"));
    Ok(())
}

fn seed_lexical_and_concept_catalog(root: &std::path::Path) -> TestResult {
    for idx in 0..65_usize {
        write_skill_md(
            root,
            &format!("lex-{idx:02}"),
            "Quartz Guide",
            "Quartz lexical winner",
            &["quartz"],
            "Contains quartz surface token.",
        )?;
    }
    write_skill_md(
        root,
        "concept-only-a",
        "Docker Helper",
        "Container builds in Docker",
        &["docker"],
        "Multi-stage dockerfile guide.",
    )?;
    Ok(())
}

#[test]
fn concept_only_candidates_never_evict_positive_lexical_winners_at_cap_64() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    seed_lexical_and_concept_catalog(&root)?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    let rev = publish_roots(&store, dir.path(), &[global])?;
    let (_, eligible) = store.list_eligible_skills_with_revision("/proj")?;
    // The inflection triggers the Docker concept without a legacy surface translation.
    let query = "quartz контейнеров";

    // Act
    let scored = score_lexical_candidates_at_revision_with_arms(
        &store,
        "/proj",
        DualStage1Query {
            raw: query,
            fts: query,
            pull_scope: false,
            arms: RetrievalArmConfig::all(),
        },
        &eligible,
        rev,
    )?;
    let outcome = select_shortlist(query, &scored, 64, Stage1Mode::OnlineSemantic);
    let ShortlistOutcome::Shortlisted(items) = outcome else {
        return Err(format!("Expected Shortlisted, got {outcome:?}").into());
    };

    // Assert
    assert_eq!(items.len(), 64);
    assert!(items.iter().all(|cand| cand.is_lexical_winner));
    assert!(items.iter().all(|cand| cand.skill_id != "concept-only-a"));
    Ok(())
}

#[test]
fn hidden_project_rows_leave_phase2_literal_stem_and_concept_scores_invariant() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let global_dir = dir.path().join("global");
    let hidden_dir = dir.path().join("hidden");
    write_skill_md(
        &global_dir,
        "cpp-mig",
        "C++ Migration",
        "Migrating C++ storage schemas",
        &["C++", "migration"],
        "Handle C++ migrating steps.",
    )?;
    write_skill_md(
        &global_dir,
        "other",
        "Other",
        "Plain guide",
        &["plain"],
        "Other text",
    )?;
    let global = root_descriptor(&global_dir, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), std::slice::from_ref(&global))?;
    let arms = RetrievalArmConfig::all();
    let query = "C++ миграцию deployed";
    let before = store.query_lexical_candidates_with_arms("/project-a", query, arms)?;

    // Add 30 hidden rows in another project containing the exact same literal and concept.
    for idx in 0..30_usize {
        write_skill_md(
            &hidden_dir,
            &format!("hid-{idx:02}"),
            "C++ Migration Hidden",
            "Migrating C++ storage schemas",
            &["C++", "migration"],
            "Handle C++ migrating steps.",
        )?;
    }
    let hidden = root_descriptor(
        &hidden_dir,
        RootKind::Project,
        "project:other",
        100,
        Some("/project-b"),
    )?;
    publish_roots(&store, dir.path(), &[global, hidden])?;

    // Act
    let after = store.query_lexical_candidates_with_arms("/project-a", query, arms)?;

    // Assert
    assert_eq!(before.len(), 1);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].record.key, before[0].record.key);
    assert!((after[0].evidence.bm25 - before[0].evidence.bm25).abs() < 1e-12);
    assert_eq!(
        after[0].evidence.concept_signal_bps,
        before[0].evidence.concept_signal_bps
    );
    Ok(())
}
