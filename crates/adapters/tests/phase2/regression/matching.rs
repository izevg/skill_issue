//! Round 2 regression tests for backticked literals before punctuation, CLI flag stemmer guards,
//! underscore identifier boundaries, local sentence-window cues, and negative-span FTS exclusion.

use skill_issue_adapters::lexical::Phase2LexicalAnalyzer;
use skill_issue_application::ports::{LexicalAnalyzerPort, RootKind, StateStorePort};
use skill_issue_domain::retrieval::{DocumentTextFields, RetrievalArmConfig};

use crate::{TestResult, open_temp_store, publish_roots, root_descriptor, write_skill_md};

#[test]
fn markdown_backticked_cpp_and_csharp_before_punctuation_match_in_docs_and_queries() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(
        &root,
        "cpp-md",
        "Native Audit",
        "Review `C++`, allocations cleanly",
        &[],
        "Use RAII in `C++`, modules.",
    )?;
    write_skill_md(
        &root,
        "csharp-md",
        "Managed Audit",
        "Review `C#`. runtime spans",
        &[],
        "Tune GC for `C#`. services.",
    )?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;

    // Act
    let cpp_hits = store.query_lexical_candidates("/proj", "Check `C++`, memory")?;
    let csharp_hits = store.query_lexical_candidates("/proj", "Check `C#`. tasks")?;

    // Assert
    assert_eq!(cpp_hits.len(), 1);
    assert_eq!(cpp_hits[0].record.key.skill_id, "cpp-md");
    assert_eq!(csharp_hits.len(), 1);
    assert_eq!(csharp_hits[0].record.key.skill_id, "csharp-md");
    Ok(())
}

#[test]
fn protected_cli_flag_never_stems_into_prose_even_when_literal_arm_is_disabled() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(
        &root,
        "prose-applied",
        "Prose Style",
        "Applied clear prose guidelines",
        &["prose"],
        "Always applied plain wording when editing essays.",
    )?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;
    let analyzer = Phase2LexicalAnalyzer::try_new()?;

    // Act
    let morph_analysis = analyzer.analyze_query("--apply", RetrievalArmConfig::morphology_only());
    let all_analysis = analyzer.analyze_query("--apply", RetrievalArmConfig::all());
    let morph_hits = store.query_lexical_candidates_with_arms(
        "/proj",
        "--apply",
        RetrievalArmConfig::morphology_only(),
    )?;

    // Assert
    assert!(morph_analysis.stems.is_empty());
    assert!(all_analysis.stems.is_empty());
    assert!(morph_hits.is_empty());
    Ok(())
}

#[test]
fn underscore_identifiers_and_cross_sentence_cues_never_false_trigger_concepts() -> TestResult {
    // Arrange
    let analyzer = Phase2LexicalAnalyzer::try_new()?;
    let arms = RetrievalArmConfig::concepts_only();
    let cross_field_doc = DocumentTextFields {
        name: "Data Table Helper",
        description: "Render generic list items",
        keywords: "table",
        headings: "Layout",
        body: "Print a blank sheet for notes.",
    };

    // Act
    let underscore_hit = analyzer.analyze_query("inspect git_status output", arms);
    let cross_sentence = analyzer.analyze_query(
        "таблица пользователей. Перейди к следующему заданию и распечатай пустой лист.",
        arms,
    );
    let same_sentence =
        analyzer.analyze_query("таблица пользователей, добавь формулу на лист эксель", arms);
    let doc_analysis = analyzer.analyze_document(&cross_field_doc);

    // Assert
    assert!(underscore_hit.concept_hits.is_empty());
    assert!(cross_sentence.concept_hits.is_empty());
    assert!(
        same_sentence
            .concept_hits
            .iter()
            .any(|h| h.concept_id == "spreadsheet")
    );
    assert!(
        doc_analysis
            .concept_hits
            .iter()
            .all(|h| h.concept_id != "spreadsheet")
    );
    Ok(())
}

#[test]
fn negative_cue_spans_are_excluded_from_positive_fts_while_keeping_unrelated_terms() -> TestResult {
    // Arrange
    let (dir, store, _) = open_temp_store()?;
    let root = dir.path().join("global");
    write_skill_md(
        &root,
        "ui-motion-craft",
        "UI Motion Craft",
        "Smooth animations, microinteractions, and spring transitions",
        &["animation", "анимация"],
        "Build smooth animation and анимацию curves.",
    )?;
    write_skill_md(
        &root,
        "sql-migrations",
        "SQL Migrations",
        "Reversible PostgreSQL schema migrations",
        &["postgres", "migration"],
        "Author safe postgres migration scripts.",
    )?;
    let global = root_descriptor(&root, RootKind::Global, "global", 10, None)?;
    publish_roots(&store, dir.path(), &[global])?;

    // Act
    let en_neg = store.query_lexical_candidates(
        "/proj",
        "Please disable animation completely for this kiosk screen",
    )?;
    let ru_neg = store.query_lexical_candidates(
        "/proj",
        "Пожалуйста отключи анимацию полностью на этом экране",
    )?;
    let mixed = store.query_lexical_candidates(
        "/proj",
        "Please disable animation and fix postgres migration",
    )?;

    // Assert
    assert!(en_neg.is_empty());
    assert!(ru_neg.is_empty());
    assert_eq!(mixed.len(), 1);
    assert_eq!(mixed[0].record.key.skill_id, "sql-migrations");
    Ok(())
}
