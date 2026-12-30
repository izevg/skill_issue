use skill_issue_domain::governance::{
    AuditSkillInput, CollisionRelation, aggregate_hygiene, detect_scope_collisions,
    is_canonical_domain, normalize_domain,
};
use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};

fn skill_input(
    id: &str,
    desc: &str,
    keywords: &[&str],
    domain: Option<&str>,
    requires: &[&str],
) -> AuditSkillInput {
    AuditSkillInput {
        scope_root_id: "global".into(),
        skill_id: id.into(),
        name: id.into(),
        description: desc.into(),
        keywords: keywords.iter().map(|s| (*s).to_owned()).collect(),
        effective_aliases: Vec::new(),
        roles: Vec::new(),
        domain: domain.map(str::to_owned),
        requires: requires.iter().map(|s| (*s).to_owned()).collect(),
        conflicts_with: Vec::new(),
    }
}

#[test]
fn boilerplate_only_overlap_does_not_flag_false_collision() {
    // Arrange
    let a = skill_input(
        "alpha-guide",
        "Skill guide for agent workflow best practices using code files",
        &["workflow", "guide"],
        Some("docs"),
        &[],
    );
    let b = skill_input(
        "beta-helper",
        "Agent skill helper for task code files and project workflow",
        &["agent", "task"],
        Some("docs"),
        &[],
    );

    // Act
    let collisions = detect_scope_collisions(&[a, b]);

    // Assert
    assert!(collisions.is_empty());
}

#[test]
fn collision_audit_distinguishes_alternatives_from_complements() {
    // Arrange
    let alt_a = skill_input(
        "pg-migrate",
        "Postgres schema migration rollback tool",
        &["postgres", "migration", "rollback"],
        Some("backend"),
        &[],
    );
    let alt_b = skill_input(
        "sql-migrate",
        "Postgres schema migration rollback guide",
        &["postgres", "migration", "rollback"],
        Some("backend"),
        &[],
    );
    let comp = skill_input(
        "pg-backup",
        "Postgres schema snapshot before migration rollback",
        &["postgres", "migration", "snapshot"],
        Some("devops"),
        &["pg-migrate"],
    );

    // Act
    let collisions = detect_scope_collisions(&[alt_a, alt_b, comp]);

    // Assert
    let alt_pair = collisions
        .iter()
        .find(|c| c.skill_a == "pg-migrate" && c.skill_b == "sql-migrate");
    let comp_pair = collisions
        .iter()
        .find(|c| c.skill_a == "pg-backup" && c.skill_b == "pg-migrate");
    assert_eq!(
        alt_pair.map(|c| c.relation),
        Some(CollisionRelation::Alternative)
    );
    assert_eq!(
        comp_pair.map(|c| c.relation),
        Some(CollisionRelation::Complement)
    );
}

#[test]
fn hygiene_aggregation_reports_both_total_counts_and_unique_affected_files() {
    // Arrange
    let rows = [
        (
            "global",
            "a/SKILL.md",
            SkillIssueSeverity::Warning,
            SkillIssueCode::ResourceMissingRef,
        ),
        (
            "global",
            "a/SKILL.md",
            SkillIssueSeverity::Warning,
            SkillIssueCode::ResourceMissingRef,
        ),
        (
            "global",
            "a/SKILL.md",
            SkillIssueSeverity::Warning,
            SkillIssueCode::MissingKeywords,
        ),
        (
            "global",
            "b/SKILL.md",
            SkillIssueSeverity::Warning,
            SkillIssueCode::MissingKeywords,
        ),
        (
            "global",
            "c/SKILL.md",
            SkillIssueSeverity::Error,
            SkillIssueCode::InvalidFrontmatter,
        ),
    ];

    // Act
    let summary = aggregate_hygiene(rows.into_iter());

    // Assert
    assert_eq!(summary.total_warnings, 4);
    assert_eq!(summary.unique_affected_files, 2);
    assert_eq!(summary.by_code.len(), 2);
    let missing_ref = summary
        .by_code
        .iter()
        .find(|g| g.code == SkillIssueCode::ResourceMissingRef);
    let missing_kw = summary
        .by_code
        .iter()
        .find(|g| g.code == SkillIssueCode::MissingKeywords);
    assert_eq!(
        missing_ref.map(|g| (g.total_count, g.unique_files)),
        Some((2, 1))
    );
    assert_eq!(
        missing_kw.map(|g| (g.total_count, g.unique_files)),
        Some((2, 2))
    );
}

#[test]
fn domain_vocabulary_accepts_canonical_defaults_and_custom_labels() {
    // Arrange & Act
    let canonical = normalize_domain(Some("Architecture"));
    let custom = normalize_domain(Some("bioinformatics"));

    // Assert
    assert_eq!(canonical, Some(Some("architecture".into())));
    assert!(is_canonical_domain("architecture"));
    assert_eq!(custom, Some(Some("bioinformatics".into())));
    assert!(!is_canonical_domain("bioinformatics"));
}
