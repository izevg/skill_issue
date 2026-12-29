use skill_issue_domain::safety::{SkillIssueCode, parse_and_validate_skill_md};

#[test]
fn closing_delimiter_requires_exact_line_not_prefix() {
    // Arrange
    let raw = "---\nname: demo\n---foo\ndescription: hi\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == SkillIssueCode::InvalidFrontmatter)
    );
}

#[test]
fn surgical_repair_preserves_explicit_id_comments_and_custom_fields() {
    // Arrange
    let raw = "---\nid: custom-id\n# note\nowner: team\n---\nBody text\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "dir-slug");
    let repaired = report.proposed_repair.unwrap_or_default();

    // Assert
    assert_eq!(report.resolved_id, "custom-id");
    assert!(repaired.contains("id: custom-id"));
    assert!(repaired.contains("# note"));
    assert!(repaired.contains("owner: team"));
    assert!(repaired.ends_with("Body text\n"));
}

#[test]
fn mixed_line_endings_require_manual_resolution_without_repair() {
    // Arrange
    let raw = "---\r\nname: demo\r\ndescription: ok\n---\r\nBody\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "demo");

    // Assert
    assert!(report.manual_resolution_required);
    assert_eq!(report.proposed_repair, None);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == SkillIssueCode::MixedLineEndings)
    );
}

#[test]
fn duplicate_frontmatter_key_is_rejected() {
    // Arrange
    let raw = "---\nname: a\nname: b\n---\nBody\n";

    // Act
    let report = parse_and_validate_skill_md(raw, "a");

    // Assert
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == SkillIssueCode::DuplicateKey)
    );
}
