use skill_issue_domain::governor::{MAX_TOKENS, ReadClass, Visibility, classify_shell_command};

#[test]
fn literal_cat_requires_verified_successful_execution() {
    // Arrange
    let command = "cat SKILL.md";
    let statuses = [Some(false), None, Some(true)];

    // Act
    let classes =
        statuses.map(|success| classify_shell_command(command, success, Visibility::Complete));

    // Assert
    assert_eq!(
        classes,
        [
            ReadClass::UnverifiableRead,
            ReadClass::UnverifiableRead,
            ReadClass::FullReadCandidate("SKILL.md"),
        ]
    );
}

#[test]
fn quoted_paths_preserve_literal_metacharacters_and_utf8() {
    // Arrange
    let cases = [
        ("\t cat '`[é]*$?~|<&'\t", "`[é]*$?~|<&"),
        (r#"cat "é \"text\" \$\`""#, r#"é \"text\" \$\`"#),
        (r#"cat "normal path""#, "normal path"),
    ];

    // Act
    let valid = cases.map(|(cmd, _)| classify_shell_command(cmd, Some(true), Visibility::Complete));

    // Assert
    assert_eq!(
        valid,
        cases.map(|(_, path)| ReadClass::FullReadCandidate(path))
    );
}

#[test]
fn unquoted_expansions_and_unclosed_quotes_cannot_verify_full_reads() {
    // Arrange
    let commands = [
        "cat *.md",
        "cat ?.md",
        "cat [a].md",
        "cat $name",
        "cat ~/a",
        "cat \"x`y\"",
        "cat 'unclosed",
        "cat \"unclosed",
        "cat part'joined'",
        r#"cat "even\\$expand""#,
    ];

    // Act
    let results = commands.map(|cmd| classify_shell_command(cmd, Some(true), Visibility::Complete));

    // Assert
    assert_eq!(
        results,
        std::array::from_fn(|_| ReadClass::UnverifiableRead)
    );
}

#[test]
fn unquoted_pipes_and_redirects_make_cat_partial_but_quoted_operators_are_paths() {
    // Arrange
    let commands = [
        "cat file|head",
        "cat file > output",
        "cat < file",
        "cat '>'",
        "echo file|head",
        "head file",
    ];

    // Act
    let results = commands.map(|cmd| classify_shell_command(cmd, Some(true), Visibility::Complete));

    // Assert
    assert_eq!(
        results,
        [
            ReadClass::PartialOrFilteredRead("cat"),
            ReadClass::PartialOrFilteredRead("cat"),
            ReadClass::PartialOrFilteredRead("cat"),
            ReadClass::FullReadCandidate(">"),
            ReadClass::UnverifiableRead,
            ReadClass::PartialOrFilteredRead("head"),
        ]
    );
}

#[test]
fn token_budget_counts_command_and_arguments_without_charging_trailing_whitespace() {
    // Arrange
    let commands =
        [MAX_TOKENS - 1, MAX_TOKENS].map(|count| format!("head{}\t", " file".repeat(count)));

    // Act
    let results = commands
        .each_ref()
        .map(|cmd| classify_shell_command(cmd, Some(true), Visibility::Complete));

    // Assert
    assert_eq!(
        results,
        [
            ReadClass::PartialOrFilteredRead("head"),
            ReadClass::UnverifiableRead
        ]
    );
}
