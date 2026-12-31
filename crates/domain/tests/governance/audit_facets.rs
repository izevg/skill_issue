mod boundaries;

use skill_issue_domain::governance::{
    AuditSkillInput, CollisionRelation, DomainInferenceInput, aggregate_hygiene,
    detect_scope_collisions, infer_advisory_domain, is_canonical_domain, normalize_domain,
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

#[test]
fn advisory_domain_infers_from_parent_subfolder_before_slug_and_cues() {
    // Arrange
    let input = DomainInferenceInput {
        rel_path: "skills/architectural/react-testing-unit/SKILL.md",
        skill_id: "react-testing-unit",
        description: "CSS responsive design tokens.",
        keywords: &[],
        tags: &[],
    };

    // Act
    let inferred = infer_advisory_domain(&input);

    // Assert
    assert_eq!(inferred.as_deref(), Some("architecture"));
}

#[test]
fn advisory_domain_infers_from_slug_patterns_with_testing_preceding_team() {
    // Arrange
    let cases = [
        (
            "skills/team-testing-e2e/SKILL.md",
            "team-testing-e2e",
            Some("testing"),
        ),
        (
            "skills/react-testing-unit/SKILL.md",
            "react-testing-unit",
            Some("testing"),
        ),
        ("skills/pytest/SKILL.md", "pytest", Some("testing")),
        (
            "skills/antislop-ui/SKILL.md",
            "antislop-ui",
            Some("frontend"),
        ),
        ("skills/orca-cli/SKILL.md", "orca-cli", Some("workflow")),
        (
            "skills/tavily-search/SKILL.md",
            "tavily-search",
            Some("research"),
        ),
        (
            "skills/ctf-reverse-engineering/SKILL.md",
            "ctf-reverse-engineering",
            Some("security"),
        ),
        (
            "skills/specular-lite/SKILL.md",
            "specular-lite",
            Some("architecture"),
        ),
        (
            "skills/family-office/SKILL.md",
            "family-office",
            Some("finance"),
        ),
        (
            "skills/mathematical-statistics/SKILL.md",
            "mathematical-statistics",
            Some("data"),
        ),
        (
            "skills/1c-bsl-best-practices/SKILL.md",
            "1c-bsl-best-practices",
            Some("erp"),
        ),
    ];

    // Act
    let actual: Vec<Option<String>> = cases
        .iter()
        .map(|(path, id, _)| {
            infer_advisory_domain(&DomainInferenceInput {
                rel_path: path,
                skill_id: id,
                description: "",
                keywords: &[],
                tags: &[],
            })
        })
        .collect();

    // Assert
    let expected: Vec<Option<String>> = cases
        .iter()
        .map(|(_, _, dom)| dom.map(str::to_owned))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn advisory_domain_infers_from_cues_and_leaves_unclassifiable_skills_none() {
    // Arrange
    let keywords = vec!["kubernetes".to_owned(), "terraform".to_owned()];
    let classifiable = DomainInferenceInput {
        rel_path: "skills/cluster-helper/SKILL.md",
        skill_id: "cluster-helper",
        description: "Manage helm releases and deployment pipelines.",
        keywords: &keywords,
        tags: &[],
    };
    let unclassifiable = DomainInferenceInput {
        rel_path: "skills/lint-notes/SKILL.md",
        skill_id: "lint-notes",
        description: "Review changelog punctuation.",
        keywords: &[],
        tags: &[],
    };

    // Act
    let devops = infer_advisory_domain(&classifiable);
    let none = infer_advisory_domain(&unclassifiable);

    // Assert
    assert_eq!(devops.as_deref(), Some("devops"));
    assert_eq!(none, None);
}
