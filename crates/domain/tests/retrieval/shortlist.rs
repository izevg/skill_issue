use skill_issue_domain::retrieval::{
    ShortlistCandidate, ShortlistOutcome, Stage1Mode, baseline_keyword_rank, build_fts_terms,
    select_shortlist, tokenize_query,
};

fn item(scope: &str, id: &str, lex_bps: u16) -> ShortlistCandidate {
    ShortlistCandidate {
        scope_root_id: scope.to_string(),
        skill_id: id.to_string(),
        name: id.to_string(),
        description: "desc".to_string(),
        keywords: vec!["sql".to_string()],
        lex_score_bps: lex_bps,
    }
}

#[test]
fn punctuation_only_and_malformed_hyphens_do_not_emit_slugs() {
    // Arrange
    let query = "--- -a- a--b docx-ooxml";

    // Act
    let tokens = tokenize_query(query);

    // Assert
    assert!(!tokens.contains(&"---".to_string()));
    assert!(!tokens.contains(&"-a-".to_string()));
    assert!(!tokens.contains(&"a--b".to_string()));
    assert!(tokens.contains(&"docx-ooxml".to_string()));
}

#[test]
fn fts_terms_include_prefix_for_four_char_tokens() {
    // Arrange
    let query = "rust sql";

    // Act
    let terms = build_fts_terms(query);

    // Assert
    assert!(terms.contains(&"rust*".to_string()));
    assert!(terms.contains(&"sql".to_string()));
    assert!(!terms.contains(&"sql*".to_string()));
}

#[test]
fn online_small_catalog_passes_all_through_without_lexical_floor() {
    // Arrange
    let candidates = vec![item("global", "alpha", 0)];

    // Act
    let outcome = select_shortlist(
        "\u{043f}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442}",
        &candidates,
        64,
        Stage1Mode::OnlineSemantic,
    );

    // Assert
    assert_eq!(outcome, ShortlistOutcome::FullPassThrough(candidates));
}

#[test]
fn online_65_candidate_catalog_shortlists_to_positive_hits_capped_at_64() {
    // Arrange
    let candidates: Vec<ShortlistCandidate> = (0..65_u16)
        .map(|i| item("global", &format!("s{i:02}"), i))
        .collect();

    // Act
    let outcome = select_shortlist("query", &candidates, 64, Stage1Mode::OnlineSemantic);

    // Assert
    assert!(matches!(outcome, ShortlistOutcome::Shortlisted(ref v) if v.len() == 64));
}

#[test]
fn lexical_pull_uses_caller_limit_not_online_shortlist_cap() {
    // Arrange
    let candidates: Vec<ShortlistCandidate> = (0..10_u16)
        .map(|i| item("global", &format!("s{i}"), 100 + i))
        .collect();

    // Act
    let outcome = select_shortlist("sql", &candidates, 2, Stage1Mode::LexicalPull { limit: 5 });

    // Assert
    assert!(matches!(outcome, ShortlistOutcome::LexicalHits(ref v) if v.len() == 5));
}

#[test]
fn isolated_baseline_keyword_rank_scores_exact_components() {
    // Arrange
    let cand = item("global", "sql-skill", 0);

    // Act
    let score = baseline_keyword_rank("sql", &cand);

    // Assert: name(8) + id(8) + exact_kw(10) = 26.
    assert_eq!(score, 26);
}
