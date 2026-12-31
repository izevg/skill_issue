use skill_issue_domain::DomainError;
use skill_issue_domain::retrieval::{
    LexicalEvidence, ShortlistCandidate, ShortlistOutcome, Stage1Mode, baseline_keyword_rank,
    normalize_lexical_scores, scoped_bm25_score, select_shortlist,
};

use super::item;

#[test]
fn baseline_keyword_scores_a_query_containing_a_keyword() {
    // Arrange
    let candidate = ShortlistCandidate {
        keywords: vec!["rust".into()],
        ..item("global", "tooling", 0)
    };

    // Act
    let score = baseline_keyword_rank("learn rust", &candidate);

    // Assert
    assert_eq!(score, 5);
}

#[test]
fn absolute_score_combines_direct_structural_and_concept_evidence() -> Result<(), DomainError> {
    // Arrange
    let evidence = LexicalEvidence {
        bm25: -1.0,
        project_scope_match: true,
        active_continuity: true,
        active_prereq: true,
        concept_signal_bps: 2_500,
    };
    let candidate = item("global", "rust", 0);

    // Act
    let actual = normalize_lexical_scores("learn", &[(candidate.clone(), evidence)], true)?;

    // Assert
    assert_eq!(
        actual,
        [ShortlistCandidate {
            pre_concept_score_bps: 3_333,
            lex_score_bps: 3_600,
            has_raw_positive_hit: true,
            is_lexical_winner: true,
            ..candidate
        }]
    );
    Ok(())
}

macro_rules! fallback_score {
    ($name:ident, $evidence:expr, $score:literal, $hit:literal) => {
        #[test]
        fn $name() -> Result<(), DomainError> {
            // Arrange
            let candidate = item("global", "rust", 0);
            let evidence = $evidence;

            // Act
            let actual =
                normalize_lexical_scores("learn", &[(candidate.clone(), evidence)], false)?;

            // Assert
            assert_eq!(
                actual,
                [ShortlistCandidate {
                    lex_score_bps: $score,
                    pre_concept_score_bps: 0,
                    has_raw_positive_hit: $hit,
                    is_lexical_winner: false,
                    ..candidate
                }]
            );
            Ok(())
        }
    };
}

fallback_score!(
    concept_only_score_excludes_structural_bonus,
    LexicalEvidence {
        concept_signal_bps: 2_500,
        project_scope_match: true,
        ..LexicalEvidence::default()
    },
    2_500,
    true
);
fallback_score!(
    structural_fallback_is_used_without_concept_evidence,
    LexicalEvidence {
        project_scope_match: true,
        ..LexicalEvidence::default()
    },
    5_000,
    true
);
fallback_score!(
    zero_score_has_no_raw_positive_evidence,
    LexicalEvidence::default(),
    0,
    false
);

fn concept_only(id: &str, bps: u16) -> ShortlistCandidate {
    ShortlistCandidate {
        pre_concept_score_bps: 0,
        is_lexical_winner: false,
        ..item("global", id, bps)
    }
}

#[test]
fn concept_hits_fill_only_the_slots_left_by_positive_lexical_hits() {
    // Arrange
    let lexical = item("global", "exact", 1_000);
    let concept = concept_only("primary", 6_000);
    let weaker = concept_only("secondary", 5_000);
    let not_positive = ShortlistCandidate {
        has_raw_positive_hit: false,
        ..item("global", "zero", 8_000)
    };
    let catalog = [weaker, lexical.clone(), not_positive, concept.clone()];

    // Act
    let selected = select_shortlist(
        "database",
        &catalog,
        64,
        Stage1Mode::LexicalPull { limit: 2 },
    );

    // Assert
    assert_eq!(
        selected,
        ShortlistOutcome::LexicalHits(vec![lexical, concept])
    );
}

macro_rules! bm25_zero_case {
    ($name:ident, $documents:literal, $hits:expr) => {
        #[test]
        fn $name() {
            // Arrange
            let hits = $hits;

            // Act
            let actual = scoped_bm25_score(12, 14.0, $documents, &hits).to_bits();

            // Assert
            assert_eq!(actual, 0.0_f64.to_bits());
        }
    };
}

bm25_zero_case!(bm25_ignores_hits_outside_the_visible_corpus, 0, [(2.0, 1)]);
bm25_zero_case!(
    bm25_ignores_nonfinite_term_frequency,
    5,
    [(f64::INFINITY, 1)]
);
bm25_zero_case!(bm25_ignores_nonpositive_term_frequency, 5, [(-0.1, 1)]);
bm25_zero_case!(
    bm25_ignores_terms_with_zero_visible_documents,
    5,
    [(2.0, 0)]
);

#[test]
fn bm25_keeps_the_valid_term_when_another_term_is_nonfinite() {
    // Arrange
    let hits = [(3.0, 2), (f64::INFINITY, 1)];
    let expected = -1.132_959_542_457_988_1;

    // Act
    let score = scoped_bm25_score(20, 10.0, 5, &hits);

    // Assert
    assert!((score - expected).abs() < 1e-12, "score: {score}");
}
