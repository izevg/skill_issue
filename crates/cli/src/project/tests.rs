use super::*;

#[test]
fn a_broken_git_pointer_falls_back_to_the_worktree_root() -> io::Result<()> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let nested = temp.path().join("nested");
    fs::create_dir(&nested)?;
    fs::write(temp.path().join(".git"), "gitdir: missing\n")?;
    let expected = dunce::canonicalize(temp.path())?;

    // Act
    let actual = resolve_project_root(&nested)?;

    // Assert
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn linked_worktree_without_commondir_uses_the_gitdir_grandparent() -> io::Result<()> {
    // Arrange
    let temp = tempfile::tempdir()?;
    let gitdir = temp.path().join(".git/worktrees/linked");
    fs::create_dir_all(&gitdir)?;

    // Act
    let common = worktree_common_dir(&gitdir).map_err(|error| error.stage);

    // Assert
    assert_eq!(common, Ok(temp.path().join(".git")));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_workspace_reports_git_metadata_failure() -> io::Result<()> {
    // Arrange
    let temp = tempfile::NamedTempFile::new()?;

    // Act
    let error = resolve_git_scope(temp.path())
        .err()
        .map(|error| (error.stage, error.kind));

    // Assert
    assert_eq!(error, Some(("git_metadata", io::ErrorKind::NotADirectory)));
    Ok(())
}
