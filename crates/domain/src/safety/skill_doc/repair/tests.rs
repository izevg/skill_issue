use super::{SkillIssueCode, SkillIssueSeverity, error_report, offer_repair};

#[test]
fn an_invalid_proposed_field_type_does_not_become_a_repair() {
    // Arrange
    let mut report = error_report("demo", SkillIssueCode::MissingName, "missing name", false);
    let proposed = "---\nname: false\ndescription: Demo\n---\n".to_owned();

    // Act
    offer_repair(&mut report, proposed);

    // Assert
    assert_eq!(report.proposed_repair, None);
    assert_eq!(
        report
            .diagnostics
            .last()
            .map(|issue| (issue.code, issue.severity)),
        Some((
            SkillIssueCode::InvalidFrontmatter,
            SkillIssueSeverity::Warning
        ))
    );
}
