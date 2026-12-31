use std::fs;

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn code<T>(result: Result<T, ApplicationError>) -> Option<&'static str> {
    match result {
        Err(ApplicationError::ContainmentDenied { code, .. }) => Some(code),
        _ => None,
    }
}

#[cfg(unix)]
#[test]
fn unix_walk_reports_a_missing_target_without_a_symlink_escape() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let root = Node::anchor(dir.path())?;

    // Act
    let result = resolve(root, "missing");

    // Assert
    assert_eq!(code(result), Some("BROKEN_SYMLINK"));
    Ok(())
}

#[test]
fn file_read_enforces_the_size_limit_without_truncation() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("resource"), b"1234")?;
    let accepted = resolve(Node::anchor(dir.path())?, "resource")?;
    let rejected = resolve(Node::anchor(dir.path())?, "resource")?;
    // Act
    let exact = accepted.node.read(4)?;
    let oversized = rejected.node.read(3);
    // Assert
    assert_eq!(exact, b"1234");
    assert_eq!(code(oversized), Some("FILE_TOO_LARGE"));
    Ok(())
}

#[test]
fn walk_allows_exactly_the_configured_initial_step_budget() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    let boundary = format!("{}.", "./".repeat(MAX_STEPS - 1));
    let above = format!("./{boundary}");
    // Act
    let exact = resolve(Node::anchor(dir.path())?, &boundary)?;
    let over = resolve(Node::anchor(dir.path())?, &above);
    // Assert
    assert!(exact.components.is_empty());
    assert_eq!(code(over), Some("DEPTH_EXCEEDED"));
    Ok(())
}

#[cfg(unix)]
fn link_chain(root: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::symlink;
    for link in 0..MAX_EXPANSIONS {
        symlink(
            format!("link-{}", link + 1),
            root.join(format!("link-{link}")),
        )?;
    }
    symlink("link-0", root.join("extra-expansion"))?;
    fs::write(root.join(format!("link-{MAX_EXPANSIONS}")), b"contained")
}

#[cfg(unix)]
#[test]
fn expansion_budget_counts_each_distinct_link() -> TestResult {
    // Arrange
    let dir = tempfile::tempdir()?;
    link_chain(dir.path())?;
    // Act
    let exact = resolve(Node::anchor(dir.path())?, "link-0")?;
    let contents = exact.node.read(32)?;
    let over = resolve(Node::anchor(dir.path())?, "extra-expansion");
    // Assert
    assert_eq!(contents, b"contained");
    assert_eq!(code(over), Some("DEPTH_EXCEEDED"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn link_target_components_are_charged_to_the_same_step_budget() -> TestResult {
    use std::os::unix::fs::symlink;
    // Arrange
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("file"), "ok")?;
    let target = format!("{}file", "./".repeat(MAX_STEPS - 2));
    symlink(&target, dir.path().join("boundary"))?;
    symlink(format!("./{target}"), dir.path().join("over"))?;
    // Act
    let exact = resolve(Node::anchor(dir.path())?, "boundary")?;
    let beyond = resolve(Node::anchor(dir.path())?, "over");
    // Assert
    assert_eq!(exact.components, ["file"]);
    assert_eq!(code(beyond), Some("DEPTH_EXCEEDED"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn nested_link_must_have_a_relative_target() -> TestResult {
    use std::os::unix::fs::symlink;
    // Arrange
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("nested"))?;
    fs::write(dir.path().join("nested/resource"), "contained namesake")?;
    symlink("/resource", dir.path().join("nested/link"))?;
    // Act
    let result = resolve(Node::anchor(dir.path())?, "nested/link");
    // Assert
    assert_eq!(code(result), Some("SYMLINK_ESCAPE"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn replacement_preserves_permission_bits() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    // Arrange
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("resource");
    fs::write(&path, "before")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
    let parent = Node::anchor(dir.path())?;
    let source = resolve(parent.duplicate()?, "resource")?;
    // Act
    let replaced = replace(&parent, "resource", source.node, b"after", || Ok(true))?;
    let mode = fs::metadata(&path)?.permissions().mode();
    let content = fs::read(path)?;
    // Assert
    assert!(replaced.is_some());
    assert_eq!(mode & 0o777, 0o640);
    assert_eq!(content, b"after");
    Ok(())
}
