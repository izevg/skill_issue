use skill_issue_domain::DomainError;
use skill_issue_domain::retrieval::{
    LexicalEvidence, ShortlistCandidate, ShortlistOutcome, Stage1Mode, baseline_keyword_rank,
    build_fts_terms, normalize_lexical_scores, scoped_bm25_score, select_shortlist, tokenize_query,
};

mod scoring;

fn item(scope: &str, id: &str, lex_bps: u16) -> ShortlistCandidate {
    ShortlistCandidate {
        scope_root_id: scope.to_string(),
        skill_id: id.to_string(),
        name: id.to_string(),
        description: "desc".to_string(),
        keywords: vec!["sql".to_string()],
        lex_score_bps: lex_bps,
        pre_concept_score_bps: lex_bps,
        has_raw_positive_hit: lex_bps > 0,
        is_lexical_winner: lex_bps > 0,
    }
}

fn ranked_catalog(size: u16) -> Vec<ShortlistCandidate> {
    (1..=size)
        .rev()
        .map(|score| item("global", &format!("s{score:04}"), score))
        .collect()
}

fn assert_online_passthrough(size: u16, cap: usize) {
    // Arrange
    let ranked = ranked_catalog(size);
    let input: Vec<_> = ranked.iter().rev().cloned().collect();

    // Act
    let actual = select_shortlist("rollback", &input, cap, Stage1Mode::OnlineSemantic);

    // Assert
    assert_eq!(actual, ShortlistOutcome::FullPassThrough(ranked));
}

fn assert_online_shortlist(size: u16, cap: usize) {
    // Arrange
    let ranked = ranked_catalog(size);
    let candidates: Vec<_> = ranked.iter().rev().cloned().collect();
    let expected = ranked.into_iter().take(cap).collect();

    // Act
    let actual = select_shortlist("rollback", &candidates, cap, Stage1Mode::OnlineSemantic);

    // Assert
    assert_eq!(actual, ShortlistOutcome::Shortlisted(expected));
}

fn assert_pull_hits(size: u16, limit: usize) {
    // Arrange
    let ranked = ranked_catalog(size);
    let input: Vec<_> = ranked.iter().rev().cloned().collect();
    let expected = ranked.into_iter().take(limit).collect();

    // Act
    let actual = select_shortlist("rollback", &input, 2, Stage1Mode::LexicalPull { limit });

    // Assert
    assert_eq!(actual, ShortlistOutcome::LexicalHits(expected));
}

#[test]
fn online_cap_above_two_chunks_keeps_exactly_the_first_128_hits() {
    // Arrange
    let ranked = ranked_catalog(158);
    let candidates: Vec<_> = ranked.iter().rev().cloned().collect();
    let expected = ShortlistOutcome::Shortlisted(ranked[..128].to_vec());

    // Act
    let actual = select_shortlist("rollback", &candidates, 500, Stage1Mode::OnlineSemantic);

    // Assert
    assert_eq!(actual, expected);
}

fn assert_bm25_bound(size: u32, concepts: usize) {
    let max_term_magnitude = 2.2 * ((f64::from(size) + 1.0) / 1.5).ln();
    let bound = max_term_magnitude * (concepts as f64);
    let terms = vec![(8.0, 1); concepts];
    let score = scoped_bm25_score(512, 512.0, size, &terms);
    assert!((-bound..0.0).contains(&score));
}

#[test]
fn punctuation_only_and_malformed_hyphens_do_not_emit_slugs() {
    let tokens = tokenize_query("--- -a- a--b docx-ooxml");
    assert!(!tokens.contains(&"---".to_string()));
    assert!(!tokens.contains(&"-a-".to_string()));
    assert!(!tokens.contains(&"a--b".to_string()));
    assert!(tokens.contains(&"docx-ooxml".to_string()));
}

#[test]
fn combining_marks_stay_attached_to_their_base_tokens_and_hyphenated_slugs() {
    let terms = build_fts_terms("de\u{0301}ploi cafe\u{0301}-cre\u{0300}me");
    assert!(terms.contains(&"de\u{0301}ploi".to_string()));
    assert!(terms.contains(&"de\u{0301}ploi*".to_string()));
    assert!(terms.contains(&"\"cafe\u{0301}-cre\u{0300}me\"".to_string()));
    assert!(terms.contains(&"cafe\u{0301}".to_string()));
    assert!(terms.contains(&"cre\u{0300}me".to_string()));
}

#[test]
fn fts_terms_include_prefix_for_four_char_tokens() {
    let terms = build_fts_terms("rust sql");
    assert!(terms.contains(&"rust*".to_string()));
    assert!(terms.contains(&"sql".to_string()));
    assert!(!terms.contains(&"sql*".to_string()));
}

#[test]
fn online_small_catalog_passes_all_through_without_lexical_floor() {
    let candidates = vec![item("global", "alpha", 0)];
    let outcome = select_shortlist(
        "\u{043f}\u{0440}\u{0438}\u{0432}\u{0435}\u{0442}",
        &candidates,
        64,
        Stage1Mode::OnlineSemantic,
    );
    assert_eq!(outcome, ShortlistOutcome::FullPassThrough(candidates));
}

#[test]
fn online_65_candidate_catalog_shortlists_to_positive_hits_capped_at_64() {
    let candidates: Vec<ShortlistCandidate> = (0..65_u16)
        .map(|i| item("global", &format!("s{i:02}"), i))
        .collect();
    let outcome = select_shortlist("query", &candidates, 64, Stage1Mode::OnlineSemantic);
    assert!(matches!(outcome, ShortlistOutcome::Shortlisted(ref v) if v.len() == 64));
}

#[test]
fn lexical_pull_uses_caller_limit_not_online_shortlist_cap() {
    let candidates: Vec<ShortlistCandidate> = (0..10_u16)
        .map(|i| item("global", &format!("s{i}"), 100 + i))
        .collect();
    let outcome = select_shortlist("sql", &candidates, 2, Stage1Mode::LexicalPull { limit: 5 });
    assert!(matches!(outcome, ShortlistOutcome::LexicalHits(ref v) if v.len() == 5));
}

#[test]
fn isolated_baseline_keyword_rank_scores_exact_components() {
    let cand = item("global", "sql-skill", 0);
    let score = baseline_keyword_rank("sql", &cand);
    assert_eq!(score, 26);
}

#[test]
fn quote_inside_hyphenated_slug_keeps_only_the_split_terms() {
    let tokens = tokenize_query("rust\"-ops");
    assert_eq!(tokens, ["rust", "ops"]);
}

#[test]
fn lexical_pull_retains_raw_positive_evidence_rounded_to_zero() -> Result<(), DomainError> {
    let evidence = LexicalEvidence {
        bm25: -0.00001,
        ..LexicalEvidence::default()
    };
    let candidates =
        normalize_lexical_scores("query", &[(item("global", "low", 0), evidence)], false)?;
    let expected = ShortlistCandidate {
        has_raw_positive_hit: true,
        is_lexical_winner: true,
        ..item("global", "low", 0)
    };
    let outcome = select_shortlist(
        "query",
        &candidates,
        64,
        Stage1Mode::LexicalPull { limit: 1 },
    );
    assert_eq!(outcome, ShortlistOutcome::LexicalHits(vec![expected]));
    Ok(())
}

#[test]
fn lexical_pull_orders_exact_id_by_normalized_score() -> Result<(), DomainError> {
    let hit = LexicalEvidence {
        bm25: -2.0,
        ..LexicalEvidence::default()
    };
    let raw = [
        (item("global", "exact", 0), LexicalEvidence::default()),
        (item("global", "hit", 0), hit),
    ];
    let candidates = normalize_lexical_scores("exact", &raw, false)?;
    let expected = vec![
        item("global", "hit", 10_000),
        item("global", "exact", 5_000),
    ];
    let outcome = select_shortlist(
        "exact",
        &candidates,
        64,
        Stage1Mode::LexicalPull { limit: 2 },
    );
    assert_eq!(outcome, ShortlistOutcome::LexicalHits(expected));
    Ok(())
}

macro_rules! stage1_matrix {
    ($mod_name:ident, $size:expr, $online:ident) => {
        mod $mod_name {
            use super::*;

            #[test]
            fn online_cap_1() {
                $online($size, 1);
            }

            #[test]
            fn online_cap_16() {
                $online($size, 16);
            }

            #[test]
            fn online_cap_64() {
                $online($size, 64);
            }

            #[test]
            fn online_cap_128() {
                $online($size, 128);
            }

            #[test]
            fn pull_limit_1() {
                assert_pull_hits($size, 1);
            }

            #[test]
            fn pull_limit_16() {
                assert_pull_hits($size, 16);
            }

            #[test]
            fn pull_limit_64() {
                assert_pull_hits($size, 64);
            }

            #[test]
            fn pull_limit_128() {
                assert_pull_hits($size, 128);
            }

            #[test]
            fn bm25_bound_1() {
                assert_bm25_bound(u32::from($size), 1);
            }

            #[test]
            fn bm25_bound_16() {
                assert_bm25_bound(u32::from($size), 16);
            }

            #[test]
            fn bm25_bound_64() {
                assert_bm25_bound(u32::from($size), 64);
            }

            #[test]
            fn bm25_bound_128() {
                assert_bm25_bound(u32::from($size), 128);
            }
        }
    };
}

stage1_matrix!(catalog_64, 64_u16, assert_online_passthrough);
stage1_matrix!(catalog_65, 65_u16, assert_online_shortlist);
stage1_matrix!(catalog_158, 158_u16, assert_online_shortlist);
stage1_matrix!(catalog_1000, 1000_u16, assert_online_shortlist);

#[test]
fn online_65_empty_query_returns_empty_lexical_at_cap_1() {
    let outcome = select_shortlist("", &ranked_catalog(65), 1, Stage1Mode::OnlineSemantic);
    assert_eq!(outcome, ShortlistOutcome::EmptyLexical);
}

#[test]
fn online_65_empty_query_returns_empty_lexical_at_cap_64() {
    let outcome = select_shortlist("", &ranked_catalog(65), 64, Stage1Mode::OnlineSemantic);
    assert_eq!(outcome, ShortlistOutcome::EmptyLexical);
}

#[test]
fn scoped_bm25_increases_in_magnitude_with_weighted_term_frequency() {
    let scores = [1.0, 3.0, 8.0, 32.0].map(|tf| scoped_bm25_score(24, 24.0, 65, &[(tf, 1)]));
    assert!(scores.is_sorted_by(|a, b| a > b));
}

#[test]
fn scoped_bm25_decreases_in_magnitude_with_visible_document_frequency() {
    let scores = [1, 16, 64, 65].map(|df| scoped_bm25_score(24, 24.0, 65, &[(8.0, df)]));
    assert!(scores.is_sorted_by(|a, b| a < b));
}

#[test]
fn scoped_bm25_decreases_in_magnitude_with_document_length() {
    let scores = [6, 24, 96, 384].map(|len| scoped_bm25_score(len, 24.0, 65, &[(8.0, 1)]));
    assert!(scores.is_sorted_by(|a, b| a < b));
}

#[test]
fn scoped_bm25_matches_z3_correspondence_fixture_for_mixed_zero_length_corpus() {
    let expected = -(2.0_f64.ln() * (17.6 / 10.1));
    let score = scoped_bm25_score(6, 3.0, 2, &[(8.0, 1)]);
    assert!((score - expected).abs() < 1e-12);
    assert!((score + 1.207860433450994).abs() < 1e-12);
}

#[test]
fn scoped_bm25_matches_z3_fixture_for_one_hit_in_sixty_five() {
    // Arrange
    let expected = -(44.0_f64.ln() * (44.0 / 23.0));
    // Act
    let score = scoped_bm25_score(24, 24.0, 65, &[(8.0, 1)]);
    // Assert
    assert!((score - expected).abs() < 1e-12);
    assert!((score + 7.2393192996697175).abs() < 1e-12);
}

#[test]
fn scoped_bm25_gives_zero_without_any_term_hits() {
    let score = scoped_bm25_score(24, 24.0, 65, &[]);
    assert_eq!(score, 0.0);
}
