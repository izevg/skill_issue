use rusqlite::Connection;
use skill_issue_adapters::sqlite_store::SqliteStore;
use skill_issue_application::ports::{LexicalCandidateHit, RootKind, StateStorePort};
use skill_issue_domain::retrieval::scoped_bm25_score;

use super::{
    super::{TestResult, database, index},
    retrieval_root, write_custom_skill, write_named_skill,
};

#[test]
fn morphology_fills_missing_stems_without_double_counting_exact_matches() -> TestResult {
    // Arrange
    use skill_issue_domain::retrieval::RetrievalArmConfig;
    let (_dir, store) = indexed_docs(&[
        ("exact", "Planning", "Guide", "Instructions"),
        ("fallback", "Plan", "Guide", "Instructions"),
    ])?;
    let base = RetrievalArmConfig::baseline();
    let morphology = RetrievalArmConfig {
        morphology: true,
        ..base
    };

    // Act
    let surface = store.query_lexical_candidates_with_arms("/project", "planning", base)?;
    let expanded = store.query_lexical_candidates_with_arms("/project", "planning", morphology)?;
    let exact = score(&expanded, "exact")?;
    let stem = score(&expanded, "fallback")?;

    // Assert
    assert_only_hit(&surface, "exact");
    assert_eq!(exact, surface[0].evidence.bm25);
    assert_eq!(expanded.len(), 2);
    assert!(stem < 0.0);
    Ok(())
}

fn indexed_docs(rows: &[(&str, &str, &str, &str)]) -> TestResult<(tempfile::TempDir, SqliteStore)> {
    let (dir, store, _) = database()?;
    let root = dir.path().join("global");
    for &(id, name, description, body) in rows {
        write_custom_skill(&root, id, name, description, "", body)?;
    }
    let global = retrieval_root(&root, RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[global])?;
    Ok((dir, store))
}

fn score(hits: &[LexicalCandidateHit], id: &str) -> TestResult<f64> {
    hits.iter()
        .find(|hit| hit.record.key.skill_id == id)
        .map(|hit| hit.evidence.bm25)
        .ok_or_else(|| format!("Missing hit {id}").into())
}

fn assert_only_hit(hits: &[LexicalCandidateHit], id: &str) {
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record.key.skill_id, id);
}

#[test]
fn accented_exact_and_prefix_queries_match_unicode61_normalized_vocabulary() -> TestResult {
    // Arrange
    let (_dir, store) = indexed_docs(&[(
        "french-ops",
        "French Ops",
        "Guide complet",
        "café déploiement café crème",
    )])?;

    // Act
    let exact_accent = store.query_lexical_candidates("/project", "café")?;
    let prefix_accent = store.query_lexical_candidates("/project", "déploi")?;
    let hyphen_accent = store.query_lexical_candidates("/project", "café-crème")?;

    // Assert
    assert_only_hit(&exact_accent, "french-ops");
    assert_only_hit(&prefix_accent, "french-ops");
    assert_only_hit(&hyphen_accent, "french-ops");
    Ok(())
}

#[test]
fn combining_diacritical_mark_queries_match_precomposed_indexed_words() -> TestResult {
    // Arrange
    let (_dir, store) = indexed_docs(&[(
        "french-nfd",
        "French NFD",
        "Guide complet",
        "café déploiement",
    )])?;

    // Act
    let nfd_exact = store.query_lexical_candidates("/project", "cafe\u{0301}")?;
    let nfd_prefix = store.query_lexical_candidates("/project", "de\u{0301}ploi")?;

    // Assert
    assert_only_hit(&nfd_exact, "french-nfd");
    assert_only_hit(&nfd_prefix, "french-nfd");
    Ok(())
}

#[test]
fn exact_term_scores_strictly_higher_than_prefix_only_match_on_equal_length_docs() -> TestResult {
    // Arrange
    let (_dir, store) = indexed_docs(&[
        ("doc-exact", "Alpha", "Guide", "rust"),
        ("doc-prefix", "Alpha", "Guide", "rustic"),
    ])?;

    // Act
    let hits = store.query_lexical_candidates("/project", "rust")?;

    // Assert
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].record.key.skill_id, "doc-exact");
    assert_eq!(hits[1].record.key.skill_id, "doc-prefix");
    assert!(hits[0].evidence.bm25 < hits[1].evidence.bm25);
    Ok(())
}

#[test]
fn adjacent_hyphenated_phrase_outranks_reversed_gapped_and_cross_column_matches() -> TestResult {
    // Arrange
    let (_dir, store) = indexed_docs(&[
        ("adjacent", "Doc", "Item", "red blue filler pad"),
        ("reversed", "Doc", "Item", "blue red filler pad"),
        ("gapped", "Doc", "Item", "red gap blue filler"),
        ("overlapping", "Doc", "Item", "red blue red"),
    ])?;

    // Act
    let hits = store.query_lexical_candidates("/project", "red-blue")?;
    let adjacent = score(&hits, "adjacent")?;
    let reversed = score(&hits, "reversed")?;
    let gapped = score(&hits, "gapped")?;
    let overlapping = score(&hits, "overlapping")?;

    // Assert
    assert_eq!(hits.len(), 4);
    assert!(adjacent < reversed);
    assert!(adjacent < gapped);
    assert!(overlapping < reversed);
    assert!((reversed - gapped).abs() < 1e-12);
    Ok(())
}

#[test]
fn phrase_match_does_not_span_across_different_indexed_columns() -> TestResult {
    // Arrange
    let (_dir, store) = indexed_docs(&[
        ("same-col", "alpha", "beta", "red blue"),
        ("cross-col", "alpha", "red", "blue"),
    ])?;

    // Act
    let phrase_hits = store.query_lexical_candidates("/project", "red-blue")?;
    let split_hits = store.query_lexical_candidates("/project", "red blue")?;
    let same_phrase = score(&phrase_hits, "same-col")?;
    let same_split = score(&split_hits, "same-col")?;
    let cross_phrase = score(&phrase_hits, "cross-col")?;
    let cross_split = score(&split_hits, "cross-col")?;

    // Assert
    assert!(same_phrase < same_split);
    assert!((cross_phrase - cross_split).abs() < 1e-12);
    Ok(())
}

#[test]
fn mixed_zero_length_population_uses_exact_mean_without_per_doc_floor() -> TestResult {
    // Arrange
    let (_dir, store) = indexed_docs(&[
        ("punct-only", "---", "", "..."),
        ("six-tokens", "alpha", "beta", "gamma delta epsilon zeta"),
    ])?;
    let db = Connection::open(store.path())?;
    let counts: Vec<(String, i64)> = db
        .prepare("SELECT skill_id, indexed_token_count FROM skills ORDER BY skill_id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    // Exact mean of [0, 6] is 3.0 (not 3.5). Query "zeta" emits Exact("zeta") + Prefix("zeta"),
    // each with weighted_tf = 1.0 (body) and df = 1 over N_V = 2.
    let expected = scoped_bm25_score(6, 3.0, 2, &[(1.0, 1), (1.0, 1)]);

    // Act
    let hits = store.query_lexical_candidates("/project", "zeta")?;

    // Assert
    assert_eq!(counts, [("punct-only".into(), 0), ("six-tokens".into(), 6)]);
    assert_eq!(hits.len(), 1);
    assert!((hits[0].evidence.bm25 - expected).abs() < 1e-12);
    Ok(())
}

#[test]
fn empty_and_all_zero_token_populations_return_empty_hits_cleanly() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let empty_hits = store.query_lexical_candidates("/project", "zeta")?;
    let root_dir = dir.path().join("global-zero-only");
    write_custom_skill(&root_dir, "punct-only", "---", "", "", "...")?;
    let root = retrieval_root(&root_dir, RootKind::Global, "global", 10, None)?;
    index(&store, dir.path(), &[root])?;

    // Act
    let zero_pop_hits = store.query_lexical_candidates("/project", "zeta")?;
    let punct_query_hits = store.query_lexical_candidates("/project", "---")?;

    // Assert
    assert!(empty_hits.is_empty());
    assert!(zero_pop_hits.is_empty());
    assert!(punct_query_hits.is_empty());
    Ok(())
}

#[test]
fn shadowed_lower_priority_row_never_changes_visible_bm25_score() -> TestResult {
    // Arrange
    let (dir, store, _clock) = database()?;
    let global_dir = dir.path().join("global-shadow");
    let proj_dir = dir.path().join("proj-shadow");
    write_named_skill(&proj_dir, "shared", "Project shared", "alpha unique")?;
    write_named_skill(&global_dir, "other", "Global other", "alpha beta")?;
    let global = retrieval_root(&global_dir, RootKind::Global, "global", 10, None)?;
    let project = retrieval_root(
        &proj_dir,
        RootKind::Project,
        "project:main",
        100,
        Some("/project"),
    )?;
    index(&store, dir.path(), &[global.clone(), project.clone()])?;
    let before = store.query_lexical_candidates("/project", "alpha")?;
    write_named_skill(
        &global_dir,
        "shared",
        "Shadowed global",
        "alpha alpha alpha alpha alpha",
    )?;
    index(&store, dir.path(), &[global, project])?;

    // Act
    let after = store.query_lexical_candidates("/project", "alpha")?;

    // Assert
    assert_eq!(before.len(), 2);
    assert_eq!(after.len(), 2);
    assert!(before.iter().zip(&after).all(|(old, new)| {
        old.record.key.slot_id() == new.record.key.slot_id()
            && (old.evidence.bm25 - new.evidence.bm25).abs() < 1e-12
    }));
    Ok(())
}

const UNICODE_DOCS: &[(&str, &str, &str, &str)] = &[
    (
        "match",
        "Plain",
        "Guide",
        "Ԩabc café déploiement rust\u{035c}abcd",
    ),
    ("gap", "Plain", "Guide", "rust gap abcd"),
    ("extended-first", "Plain", "Guide", "rustic\u{035c}abcd"),
];

const THREE_PART_DOCS: &[(&str, &str, &str, &str)] = &[
    ("match", "Plain", "Guide", "rust\u{035c}ab\u{035c}cdef"),
    (
        "extended-middle",
        "Plain",
        "Guide",
        "rust\u{035c}abx\u{035c}cdef",
    ),
];

fn match_parity(
    store: &SqliteStore,
    query: &str,
    expression: &str,
) -> TestResult<(Vec<String>, Vec<String>)> {
    let db = Connection::open(store.path())?;
    let direct = db
        .prepare("SELECT skill_id FROM skills_fts WHERE skills_fts MATCH ?1")?
        .query_map([expression], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let actual = store
        .query_lexical_candidates("/project", query)?
        .into_iter()
        .map(|hit| hit.record.key.skill_id)
        .collect();
    Ok((direct, actual))
}

macro_rules! parity_case {
    ($name:ident, $query:literal, $expression:literal) => {
        parity_case!($name, $query, $expression, UNICODE_DOCS);
    };
    ($name:ident, $query:literal, $expression:literal, $docs:ident) => {
        #[test]
        fn $name() -> TestResult {
            // Arrange
            let (_dir, store) = indexed_docs($docs)?;
            let expected = vec!["match".to_string()];
            // Act
            let (direct, actual) = match_parity(&store, $query, $expression)?;
            // Assert
            assert_eq!(direct, expected);
            assert_eq!(actual, direct);
            Ok(())
        }
    };
}

parity_case!(
    unicode61_keeps_original_spelling,
    "\u{0528}abc",
    "\"\u{0528}abc\""
);
parity_case!(
    unicode61_split_prefix_requires_adjacency,
    "rust\u{035c}ab",
    "\"rust\u{035c}ab\"*"
);
parity_case!(
    unicode61_prefix_requires_an_exact_middle_token,
    "rust\u{035c}ab\u{035c}cd",
    "\"rust\u{035c}ab\u{035c}cd\"*",
    THREE_PART_DOCS
);
parity_case!(accented_exact_matches_fts, "café", "\"café\"");
parity_case!(accented_prefix_matches_fts, "déploi", "\"déploi\"*");

#[test]
fn overlapping_phrase_counts_both_anchors() -> TestResult {
    // Arrange
    let (dir, store, _) = database()?;
    let root = dir.path().join("overlap");
    write_custom_skill(&root, "repeat", "Plain", "Guide", "", "red red red")?;
    index(
        &store,
        dir.path(),
        &[retrieval_root(&root, RootKind::Global, "global", 10, None)?],
    )?;
    // N = df = 1. Three red instances and two adjacent red-red pairs.
    let expected = -(4.0_f64 / 3.0).ln() * (6.6 / 4.2 + 4.4 / 3.2);

    // Act
    let hits = store.query_lexical_candidates("/project", "red-red")?;

    // Assert
    assert_eq!(hits.len(), 1);
    assert!((hits[0].evidence.bm25 - expected).abs() < 1e-12);
    Ok(())
}

#[test]
fn indexed_mixed_lengths_match_the_domain_and_z3_fixture_a() -> TestResult {
    // Arrange
    let (_dir, store) = indexed_docs(&[
        ("punct", "---", "", "..."),
        ("six", "ore", "beta", "gamma delta epsilon zeta"),
    ])?;

    // Act
    let hits = store.query_lexical_candidates("/project", "ore")?;

    // Assert
    assert_only_hit(&hits, "six");
    assert!((hits[0].evidence.bm25 + 1.207860433450994).abs() < 1e-12);
    Ok(())
}

#[test]
fn indexed_single_hit_matches_the_domain_and_z3_fixture_b() -> TestResult {
    // Arrange
    // The heading is also in the body. Each document has 24 tokens.
    let body = format!("# ore\n{}", "pad ".repeat(20));
    let filler = "pad ".repeat(22);
    let ids = (0..64).map(|i| format!("peer-{i}")).collect::<Vec<_>>();
    let mut rows = vec![("single", "Doc", "ore", body.as_str())];
    rows.extend(
        ids.iter()
            .map(|id| (id.as_str(), "Doc", "Item", filler.as_str())),
    );
    let (_dir, store) = indexed_docs(&rows)?;

    // Act
    let hits = store.query_lexical_candidates("/project", "ore")?;

    // Assert
    assert_only_hit(&hits, "single");
    assert!((hits[0].evidence.bm25 + 7.2393192996697175).abs() < 1e-12);
    Ok(())
}
