use skill_issue_application::ports::ScopedSkillRoot;

use super::*;

fn scoped_root(id: &str, kind: RootKind) -> ScopedSkillRoot {
    ScopedSkillRoot {
        scope_root_id: id.into(),
        scope_kind: kind,
        project_key: Some("selected".into()),
        root_path: id.into(),
        priority: 10,
        portable_namespace: None,
    }
}

#[test]
fn catalog_requires_a_matching_root_and_project_for_scoped_diagnostics() -> Result<(), Failure> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let mut runtime = Runtime::open(crate::runtime::test_local(temp.path()))?;
    runtime.roots = vec![
        scoped_root("extra", RootKind::Extra),
        scoped_root("project", RootKind::Project),
    ];
    let cases = [
        ("selected", "extra"),
        ("other", "extra"),
        ("selected", "project"),
        ("other", "project"),
        ("selected", "unknown"),
    ];

    // Act
    let visible = cases.map(|(project, id)| visible_root(&runtime, project, id));

    // Assert
    assert_eq!(visible, [true, false, true, false, false]);
    Ok(())
}

#[test]
fn repair_availability_distinguishes_frontmatter_from_path_diagnostics() {
    // Arrange
    let repairable = [json!({"code": "MISSING_DESCRIPTION"})];
    let unsafe_path = [json!({"code": "SYMLINK_ESCAPE"})];

    // Act
    let choices = [is_repairable(&repairable), is_repairable(&unsafe_path)];

    // Assert
    assert_eq!(choices, [true, false]);
}
