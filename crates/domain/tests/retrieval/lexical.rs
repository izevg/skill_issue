use std::collections::BTreeSet;

use skill_issue_domain::DomainError;
use skill_issue_domain::retrieval::{
    ConceptEvidenceKind, ConceptHit, LexicalEvidence, MAX_CONCEPT_WEIGHT_BPS,
    MAX_TOTAL_CONCEPT_SIGNAL_BPS, ProtectedLiteralKind, ShortlistCandidate, ShortlistOutcome,
    Stage1Mode, bounded_concept_signal_bps, deduplicate_concept_hits, encode_protected_literal,
    extract_protected_literals, has_usable_query_terms, is_natural_language_span,
    is_protected_code_literal, normalize_lexical_scores, select_shortlist, tokenize_query,
    tokenize_topic_drift, topic_drift_bps,
};

#[test]
fn protected_literal_extraction_preserves_technical_tokens_and_avoids_collisions() {
    // Arrange
    let raw = "Fix C++ vs C# in src/main.rs with --apply --json t3.json a.b.c pdf-extract k8s SQLite noul";

    // Act
    let literals = extract_protected_literals(raw);
    let raws: Vec<&str> = literals.iter().map(|l| l.raw.as_str()).collect();
    let encoded: BTreeSet<&str> = literals.iter().map(|l| l.encoded.as_str()).collect();

    // Assert
    assert_eq!(
        raws,
        [
            "c++",
            "c#",
            "src/main.rs",
            "--apply",
            "--json",
            "t3.json",
            "a.b.c",
            "pdf-extract",
            "k8s",
            "sqlite",
            "noul",
        ]
    );
    assert_eq!(encoded.len(), literals.len());
    assert_ne!(
        encode_protected_literal("c++"),
        encode_protected_literal("c#")
    );
    assert_ne!(
        encode_protected_literal("c++"),
        encode_protected_literal("c")
    );
    assert!(literals.iter().all(|l| l.encoded.starts_with("xlit")));
    assert!(
        literals
            .iter()
            .all(|l| l.encoded.chars().all(|c| c.is_ascii_alphanumeric()))
    );
}

#[test]
fn backticked_code_literals_are_preserved_without_stemming_code_keywords() {
    // Arrange
    let raw = "Inspect `class` `use` `type` and git history";

    // Act
    let literals = extract_protected_literals(raw);
    let kinds: Vec<(&str, ProtectedLiteralKind)> =
        literals.iter().map(|l| (l.raw.as_str(), l.kind)).collect();

    // Assert
    assert_eq!(
        kinds,
        [
            ("class", ProtectedLiteralKind::CodeLiteral),
            ("use", ProtectedLiteralKind::CodeLiteral),
            ("type", ProtectedLiteralKind::CodeLiteral),
            ("git", ProtectedLiteralKind::CodeLiteral),
        ]
    );
    assert!(is_protected_code_literal("git"));
    assert!(is_protected_code_literal("class"));
    assert!(is_protected_code_literal("use"));
    assert!(is_protected_code_literal("type"));
    assert!(!is_natural_language_span("use"));
    assert!(is_natural_language_span("migrating"));
}

#[test]
fn concept_deduplication_prefers_literal_over_stem_and_caps_total_signal() {
    // Arrange
    let hits = vec![
        ConceptHit {
            concept_id: "dbmigration".into(),
            matched_term: "миграцию".into(),
            evidence_kind: ConceptEvidenceKind::Concept,
            weight_bps: 2_200,
        },
        ConceptHit {
            concept_id: "dbmigration".into(),
            matched_term: "migration".into(),
            evidence_kind: ConceptEvidenceKind::Literal,
            weight_bps: 9_999,
        },
        ConceptHit {
            concept_id: "database".into(),
            matched_term: "postgres".into(),
            evidence_kind: ConceptEvidenceKind::Concept,
            weight_bps: 2_500,
        },
        ConceptHit {
            concept_id: "docker".into(),
            matched_term: "docker".into(),
            evidence_kind: ConceptEvidenceKind::Concept,
            weight_bps: 2_500,
        },
        ConceptHit {
            concept_id: "testing".into(),
            matched_term: "test".into(),
            evidence_kind: ConceptEvidenceKind::Concept,
            weight_bps: 2_500,
        },
    ];

    // Act
    let deduped = deduplicate_concept_hits(&hits);
    let signal = bounded_concept_signal_bps(&hits);
    let dbmig = deduped.iter().find(|h| h.concept_id == "dbmigration");

    // Assert
    assert_eq!(deduped.len(), 4);
    assert_eq!(
        dbmig.map(|h| (h.evidence_kind, h.weight_bps)),
        Some((ConceptEvidenceKind::Literal, MAX_CONCEPT_WEIGHT_BPS))
    );
    assert_eq!(signal, MAX_TOTAL_CONCEPT_SIGNAL_BPS);
}

#[test]
fn markdown_backticked_literals_before_punctuation_preserve_plus_and_hash() {
    // Arrange
    let raw = "Compare `C++`, `C#`. Also (`--apply`), and `t3.json`, plus `class`,";

    // Act
    let literals = extract_protected_literals(raw);
    let raws: Vec<&str> = literals.iter().map(|l| l.raw.as_str()).collect();

    // Assert
    assert_eq!(raws, ["c++", "c#", "--apply", "t3.json", "class"]);
}

#[test]
fn concept_only_candidates_never_evict_positive_lexical_winners() -> Result<(), DomainError> {
    // Arrange
    let mut pairs: Vec<(ShortlistCandidate, LexicalEvidence)> = (0..65_u16)
        .map(|idx| {
            let cand = ShortlistCandidate {
                scope_root_id: "global".into(),
                skill_id: format!("lex-{idx:02}"),
                name: String::new(),
                description: String::new(),
                keywords: Vec::new(),
                lex_score_bps: 0,
                pre_concept_score_bps: 0,
                has_raw_positive_hit: false,
                is_lexical_winner: false,
            };
            let ev = LexicalEvidence {
                bm25: -0.1,
                ..LexicalEvidence::default()
            };
            (cand, ev)
        })
        .collect();
    pairs.push((
        ShortlistCandidate {
            scope_root_id: "project:/proj".into(),
            skill_id: "project-concept-only".into(),
            name: String::new(),
            description: String::new(),
            keywords: Vec::new(),
            lex_score_bps: 0,
            pre_concept_score_bps: 0,
            has_raw_positive_hit: false,
            is_lexical_winner: false,
        },
        LexicalEvidence {
            project_scope_match: true,
            concept_signal_bps: MAX_TOTAL_CONCEPT_SIGNAL_BPS,
            ..LexicalEvidence::default()
        },
    ));

    // Act
    let scored = normalize_lexical_scores("query", &pairs, false)?;
    let outcome = select_shortlist("query", &scored, 64, Stage1Mode::OnlineSemantic);

    // Assert
    assert!(matches!(outcome, ShortlistOutcome::Shortlisted(ref items)
        if items.len() == 64 && items.iter().all(|c| c.is_lexical_winner && c.skill_id != "project-concept-only")));
    Ok(())
}

#[test]
fn additive_concept_boost_on_outside_cutoff_winner_never_evicts_baseline_top_k()
-> Result<(), DomainError> {
    // Arrange
    let make_cand = |id: String| ShortlistCandidate {
        scope_root_id: "global".into(),
        skill_id: id,
        name: String::new(),
        description: String::new(),
        keywords: Vec::new(),
        lex_score_bps: 0,
        pre_concept_score_bps: 0,
        has_raw_positive_hit: false,
        is_lexical_winner: false,
    };
    let mut pairs: Vec<(ShortlistCandidate, LexicalEvidence)> = (0..64_u16)
        .map(|idx| {
            let ev = LexicalEvidence {
                bm25: -2.0,
                ..LexicalEvidence::default()
            };
            (make_cand(format!("lex-{idx:02}")), ev)
        })
        .collect();
    pairs.push((
        make_cand("lex-64".into()),
        LexicalEvidence {
            bm25: -1.5,
            concept_signal_bps: MAX_TOTAL_CONCEPT_SIGNAL_BPS,
            ..LexicalEvidence::default()
        },
    ));
    pairs.reverse();

    // Act
    let scored = normalize_lexical_scores("query", &pairs, false)?;
    let outcome = select_shortlist("query", &scored, 64, Stage1Mode::OnlineSemantic);

    // Assert
    assert!(matches!(outcome, ShortlistOutcome::Shortlisted(ref items)
        if items.len() == 64 && items.iter().all(|c| c.skill_id != "lex-64")));
    Ok(())
}

#[test]
fn punctuated_language_literal_counts_as_usable_query_while_pure_punctuation_stays_empty() {
    // Arrange & Act
    let cpp_usable = has_usable_query_terms("C++");
    let csharp_usable = has_usable_query_terms("C#");
    let punct_usable = has_usable_query_terms("--- ...");

    // Assert
    assert!(cpp_usable);
    assert!(csharp_usable);
    assert!(!punct_usable);
}

#[test]
fn topic_drift_tokenizer_remains_strictly_isolated_on_surface_tokens() {
    // Arrange
    let prev: BTreeSet<String> = tokenize_topic_drift("refactor migration schema")
        .into_iter()
        .collect();
    let inflected_ru: BTreeSet<String> =
        tokenize_topic_drift("миграцию схемы").into_iter().collect();
    let same_surface: BTreeSet<String> = tokenize_query("refactor migration schema")
        .into_iter()
        .collect();

    // Act
    let ru_drift = topic_drift_bps(&inflected_ru, Some(&prev));
    let same_drift = topic_drift_bps(&same_surface, Some(&prev));

    // Assert
    assert_eq!(ru_drift, 10_000);
    assert_eq!(same_drift, 0);
}
mod boundaries;
