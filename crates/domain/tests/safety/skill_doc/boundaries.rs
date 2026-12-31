use skill_issue_domain::safety::{
    KeywordEdit, MAX_DESCRIPTION_CHARS, MAX_INDEXED_BODY_BYTES, MAX_KEYWORD_CHARS, MAX_KEYWORDS,
    SkillIssueCode, normalize_keywords, parse_and_validate_skill_md, plan_frontmatter_repair,
    skill_doc::{MAX_ROLES_PER_ENTRY, normalize_roles},
};

#[test]
fn description_warning_starts_above_the_unicode_character_limit() {
    // Arrange
    let docs = [MAX_DESCRIPTION_CHARS, MAX_DESCRIPTION_CHARS + 1].map(|len| {
        format!(
            "---\nname: demo\ndescription: {}\nkeywords: [demo]\n---\n",
            "é".repeat(len)
        )
    });

    // Act
    let warnings = docs.map(|doc| parse_and_validate_skill_md(&doc, "demo").diagnostics);

    // Assert
    assert_eq!(warnings[0], vec![]);
    assert_eq!(
        warnings[1].iter().map(|d| d.code).collect::<Vec<_>>(),
        vec![SkillIssueCode::DescriptionTooLong]
    );
}

#[test]
fn indexing_size_warning_uses_the_exact_full_document_byte_limit() {
    // Arrange
    let prefix = "---\nname: demo\ndescription: Demo\nkeywords: [demo]\n---\n";
    let docs = [256 * 1024, 256 * 1024 + 1]
        .map(|len| format!("{prefix}{}", "x".repeat(len - prefix.len())));

    // Act
    let warnings = docs.map(|doc| parse_and_validate_skill_md(&doc, "demo").diagnostics);

    // Assert
    assert_eq!(MAX_INDEXED_BODY_BYTES, 262_144);
    assert_eq!(warnings[0], vec![]);
    assert_eq!(
        warnings[1].iter().map(|d| d.code).collect::<Vec<_>>(),
        vec![SkillIssueCode::OversizedBody]
    );
}

#[test]
fn keyword_edits_reject_empty_control_and_overlong_labels() {
    // Arrange
    let exact = "é".repeat(MAX_KEYWORD_CHARS);
    let labels = [
        exact.clone(),
        format!("{exact}x"),
        "   ".into(),
        "a\u{7}b".into(),
    ];

    // Act
    let normalized = labels.map(|label| normalize_keywords(&[label]));

    // Assert
    let invalid = Err(SkillIssueCode::InvalidFrontmatter);
    assert_eq!(
        normalized,
        [Ok(vec![exact]), invalid.clone(), invalid.clone(), invalid]
    );
}

#[test]
fn keyword_count_allows_the_limit_and_rejects_one_more_distinct_entry() {
    // Arrange
    let exact = (0..MAX_KEYWORDS)
        .map(|i| format!("phrase {i}"))
        .collect::<Vec<_>>();
    let mut overflow = exact.clone();
    overflow.push("additional phrase".into());

    // Act
    let normalized = [&exact, &overflow].map(|items| normalize_keywords(items));

    // Assert
    assert_eq!(
        normalized,
        [Ok(exact), Err(SkillIssueCode::InvalidFrontmatter)]
    );
}

#[test]
fn role_limit_counts_distinct_normalized_labels() {
    // Arrange
    let exact = (0..MAX_ROLES_PER_ENTRY)
        .map(|i| format!("role {i}"))
        .collect::<Vec<_>>();
    let mut duplicate = exact.clone();
    duplicate.push(" ROLE 1 ".into());
    let mut overflow = exact.clone();
    overflow.push("additional role".into());

    // Act
    let normalized = [&duplicate, &overflow].map(|roles| normalize_roles(roles));

    // Assert
    assert_eq!(normalized, [Some(exact), None]);
}

#[test]
fn missing_frontmatter_repair_escapes_control_characters_in_the_display_name() {
    // Arrange
    let doc = "Body\n";
    let directory = "some\u{7}name";

    // Act
    let report = parse_and_validate_skill_md(doc, directory);

    // Assert
    assert_eq!(
        report.proposed_repair.as_deref(),
        Some("---\nname: \"some\\U00000007name\"\ndescription: \"\"\n---\nBody\n")
    );
}

#[test]
fn unchanged_inline_keyword_edit_produces_no_repair() {
    // Arrange
    let doc = "---\nname: demo\ndescription: Demo\nkeywords: [\"demo\"]\n---\n";
    let edit = KeywordEdit::Set(vec!["demo".into()]);

    // Act
    let report = plan_frontmatter_repair(doc, "demo", Some(&edit));

    // Assert
    assert_eq!(report.proposed_repair, None);
    assert!(!report.manual_resolution_required);
}

#[test]
fn clearing_all_keywords_with_a_block_header_comment_requires_manual_resolution() {
    // Arrange
    let doc = "---\nname: demo\ndescription: Demo\nkeywords: # important terms\n  - demo\n---\n";
    let edit = KeywordEdit::Set(vec![]);

    // Act
    let report = plan_frontmatter_repair(doc, "demo", Some(&edit));

    // Assert
    assert!(report.manual_resolution_required);
    assert_eq!(report.proposed_repair, None);
}

#[test]
fn block_keyword_replacement_preserves_crlf_and_the_next_field() {
    // Arrange
    let doc = "---\r\nname: demo\r\nkeywords:\r\n  - old\r\ndescription: Demo\r\n---\r\nBody\r\n";
    let edit = KeywordEdit::Set(vec!["new".into()]);

    // Act
    let report = plan_frontmatter_repair(doc, "demo", Some(&edit));

    // Assert
    assert_eq!(
        report.proposed_repair.as_deref(),
        Some("---\r\nname: demo\r\nkeywords: [\"new\"]\r\ndescription: Demo\r\n---\r\nBody\r\n")
    );
}
