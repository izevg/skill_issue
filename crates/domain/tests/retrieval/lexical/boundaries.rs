use skill_issue_domain::retrieval::{
    ConceptEvidenceKind, ConceptHit, ProtectedLiteralKind, bounded_concept_signal_score,
    deduplicate_concept_hits, extract_protected_literals, is_natural_language_span,
};

macro_rules! literal_case {
    ($name:ident, $input:literal, $expected:expr) => {
        #[test]
        fn $name() {
            // Arrange
            let query = $input;

            // Act
            let extracted = extract_protected_literals(query);
            let actual: Vec<_> = extracted
                .iter()
                .map(|lit| (lit.raw.as_str(), lit.kind))
                .collect();

            // Assert
            assert_eq!(actual, $expected);
        }
    };
}

literal_case!(
    flag_accepts_internal_dash_and_underscore,
    "--dry-run_fast",
    [("--dry-run_fast", ProtectedLiteralKind::CliFlag)]
);
literal_case!(flag_rejects_punctuation, "--ab+cd", []);
literal_case!(flag_requires_alphanumeric_first_character, "--_cache", []);
literal_case!(flag_requires_long_option_name, "--x", []);
literal_case!(
    dotted_path_accepts_dash_and_underscore,
    "my-file.v_one",
    [("my-file.v_one", ProtectedLiteralKind::DottedPath)]
);
literal_case!(dotted_path_rejects_non_file_punctuation, "foo+bar.rs", []);
literal_case!(dotted_path_rejects_empty_leading_segment, ".foo.rs", []);
literal_case!(dotted_path_rejects_empty_middle_segment, "foo..rs", []);
literal_case!(
    slash_path_accepts_empty_edge_segment,
    "/src/lib.rs",
    [("/src/lib.rs", ProtectedLiteralKind::SlashedPath)]
);
literal_case!(slash_path_rejects_non_alphanumeric_segment, "api/__", []);
literal_case!(
    slug_accepts_internal_underscore,
    "my_name-part",
    [("my_name-part", ProtectedLiteralKind::HyphenSlug)]
);
literal_case!(slug_rejects_punctuation, "a+b-c", []);
literal_case!(slug_rejects_underscore_only_segment, "foo-___", []);
literal_case!(slug_rejects_empty_end_segment, "foo-bar-", []);
literal_case!(
    one_backtick_does_not_mark_a_keyword_as_code,
    "\x60class class\x60",
    []
);
literal_case!(
    ordinary_words_and_unquoted_code_do_not_emit_literals,
    "class weather",
    []
);
literal_case!(
    paired_backticks_mark_keyword_as_code,
    "\x60class\x60",
    [("class", ProtectedLiteralKind::CodeLiteral)]
);
literal_case!(quoted_ordinary_word_is_not_protected, "\x60weather\x60", []);

macro_rules! span_case {
    ($name:ident, $input:literal, $expected:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let token = $input;

            // Act
            let actual = is_natural_language_span(token);

            // Assert
            assert_eq!(actual, $expected);
        }
    };
}

span_case!(three_letter_word_is_eligible_for_stemming, "oak", true);
span_case!(four_letter_word_is_eligible_for_stemming, "tree", true);
span_case!(word_may_include_combining_stress, "cafe\u{301}", true);
span_case!(
    stress_marks_without_letters_are_not_eligible,
    "\u{301}\u{301}\u{301}",
    false
);
span_case!(alphanumeric_identifier_is_not_a_word, "word7", false);
span_case!(technical_identifier_is_not_stemmed, "sqlite", false);
span_case!(punctuated_language_name_is_not_stemmed, "tla+", false);
span_case!(plain_code_keyword_is_not_stemmed, "class", false);

fn migration_hit(term: &str) -> ConceptHit {
    ConceptHit {
        concept_id: "migration".into(),
        matched_term: term.into(),
        evidence_kind: ConceptEvidenceKind::Alias,
        weight_bps: 2_000,
    }
}

#[test]
fn equal_concept_evidence_preserves_the_first_surface_term() {
    // Arrange
    let hits = [
        migration_hit("database migration"),
        migration_hit("db migration"),
    ];

    // Act
    let actual = deduplicate_concept_hits(&hits);

    // Assert
    assert_eq!(actual, &hits[..1]);
}

#[test]
fn concept_weight_is_scaled_to_an_additive_score() {
    // Arrange
    let hits = [ConceptHit {
        weight_bps: 1_250,
        ..migration_hit("migration")
    }];

    // Act
    let actual = bounded_concept_signal_score(&hits);

    // Assert
    assert_eq!(actual, 0.125);
}

#[test]
fn concept_search_tokens_distinguish_primary_and_body_evidence() {
    // Arrange
    let hit = migration_hit("db migration");

    // Act
    let tokens = (
        hit.fts_primary_token(),
        hit.fts_body_token(),
        hit.fts_token(),
    );

    // Assert
    assert_eq!(
        tokens,
        (
            "xcptpmigration".into(),
            "xcptbmigration".into(),
            "xcptpmigration".into()
        )
    );
}
