use std::collections::BTreeSet;

use skill_issue_domain::retrieval::{build_unambiguous_fts_terms, tokenize_query, topic_drift_bps};

#[test]
fn tokenizer_filters_short_parts_and_stopwords_and_keeps_slug_punctuation() {
    // Arrange
    let text = "the x (ab_cd-ef) -nope-slug- _keep-me";

    // Act
    let actual = tokenize_query(text);

    // Assert
    assert_eq!(
        actual,
        [
            "ab_cd-ef", "ab", "cd", "ef", "nope", "slug", "_keep-me", "keep", "me"
        ]
    );
}

#[test]
fn unambiguous_terms_expand_both_languages_without_reintroducing_duplicates() {
    // Arrange
    let docker = "\u{0434}\u{043e}\u{043a}\u{0435}\u{0440}";
    let database = "\u{0431}\u{0430}\u{0437}\u{0430}";
    let table = "\u{0442}\u{0430}\u{0431}\u{043b}\u{0438}\u{0446}\u{0430}";
    let text = format!("docker {docker} {database} {table}");
    let expected = [
        "docker".into(),
        "docker*".into(),
        docker.into(),
        format!("{docker}*"),
        database.into(),
        format!("{database}*"),
        "database".into(),
        "database*".into(),
        table.into(),
        format!("{table}*"),
    ];

    // Act
    let actual = build_unambiguous_fts_terms(&text);

    // Assert
    assert_eq!(actual, expected);
}

macro_rules! drift_case {
    ($name:ident, $current:expr, $previous:expr, $bps:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let current = BTreeSet::from($current.map(str::to_owned));
            let previous = BTreeSet::from($previous.map(str::to_owned));

            // Act
            let actual = topic_drift_bps(&current, Some(&previous));

            // Assert
            assert_eq!(actual, $bps);
        }
    };
}

drift_case!(one_empty_signature_means_full_drift, [], ["rust"], 10_000);
drift_case!(two_empty_signatures_have_no_drift, [], [], 0);
drift_case!(
    shared_topic_uses_rounded_jaccard_distance,
    ["rust", "build"],
    ["rust", "test"],
    6_667
);
