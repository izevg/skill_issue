use super::*;

#[test]
fn global_scan_ignores_nested_siblings_outside_the_skills_directory() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (adapter, root) = library(dir.path(), "global")?;
    let current = dir.path().join("skills/active");
    let excluded = dir.path().join("archive/inactive");
    fs::create_dir_all(&current)?;
    fs::create_dir_all(&excluded)?;
    fs::write(dir.path().join("README"), "plain file")?;
    fs::write(current.join("SKILL.md"), "active")?;
    fs::write(excluded.join("SKILL.md"), "inactive")?;
    // Act
    let result = adapter.scan_root(&root)?;
    // Assert
    assert_eq!(
        result
            .iter()
            .map(|skill| skill.rel_path.as_str())
            .collect::<Vec<_>>(),
        ["skills/active/SKILL.md"]
    );
    Ok(())
}

#[test]
fn explicit_non_global_scan_includes_nested_siblings_of_skills() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (adapter, root) = library(dir.path(), "extra")?;
    let sibling = dir.path().join("department/real");
    fs::create_dir(dir.path().join("skills"))?;
    fs::create_dir_all(&sibling)?;
    fs::write(sibling.join("SKILL.md"), "trusted skill")?;
    // Act
    let result = adapter.scan_root(&root)?;
    // Assert
    assert_eq!(
        result
            .iter()
            .map(|skill| skill.rel_path.as_str())
            .collect::<Vec<_>>(),
        ["department/real/SKILL.md"]
    );
    Ok(())
}

#[test]
fn scan_classifies_resources_without_flagging_unrelated_directories() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (adapter, root) = library(dir.path(), "extra")?;
    let skill = dir.path().join("skill");
    fs::create_dir_all(skill.join("scripts"))?;
    fs::create_dir_all(skill.join("assets"))?;
    fs::create_dir_all(skill.join("references"))?;
    fs::create_dir_all(dir.path().join("unrelated/notes"))?;
    fs::write(skill.join("SKILL.md"), "example")?;
    fs::write(skill.join("scripts/prepare"), "prepare")?;
    fs::write(skill.join("assets/template"), "template")?;
    fs::write(skill.join("references/guide.md"), "guide")?;
    // Act
    let (skills, issues) = adapter.scan_root_with_issues(&root)?;
    let found = skills.first().ok_or("missing scanned skill")?;
    let kinds = found
        .resources
        .iter()
        .map(|item| (item.rel_path.as_str(), item.kind.as_str()))
        .collect::<Vec<_>>();
    // Assert
    assert!(issues.is_empty());
    assert_eq!(
        kinds,
        [
            ("assets/template", "asset"),
            ("references/guide.md", "reference"),
            ("scripts/prepare", "script"),
        ]
    );
    Ok(())
}

#[test]
fn scan_includes_skills_at_the_last_readable_path_depth() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let (adapter, root) = library(dir.path(), "extra")?;
    let skill = format!("{}/skill", ["d"; 30].join("/"));
    fs::create_dir_all(dir.path().join(&skill))?;
    let rel = format!("{skill}/SKILL.md");
    fs::write(dir.path().join(&rel), "deep skill")?;
    // Act
    let found = adapter.scan_root(&root)?;
    // Assert
    assert_eq!(
        found
            .iter()
            .map(|skill| skill.rel_path.as_str())
            .collect::<Vec<_>>(),
        [rel.as_str()]
    );
    Ok(())
}
