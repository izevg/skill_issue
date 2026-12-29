#[cfg(unix)]
#[test]
fn resolves_longest_directory_prefix_and_preserves_final_file_symlink()
-> Result<(), Box<dyn std::error::Error>> {
    use skill_issue_harness::protocol::{canonical_dir, canonical_file};
    use std::{fs, os::unix::fs::symlink};

    // Arrange
    let scratch =
        std::env::temp_dir().join(format!("skill-issue-hook-path-{}", std::process::id()));
    fs::create_dir(&scratch)?;
    let scratch = dunce::canonicalize(&scratch)?;
    let actual = scratch.join("actual");
    fs::create_dir(&actual)?;
    symlink(&actual, scratch.join("prefix"))?;
    symlink("missing", actual.join("SKILL.md"))?;
    let cwd = scratch.to_str().ok_or("test path is not UTF-8")?;

    // Act
    let dir = canonical_dir("prefix/new/children", Some(cwd));
    let file = canonical_file("prefix/SKILL.md", Some(cwd));
    fs::remove_dir_all(&scratch)?;

    // Assert
    assert_eq!(std::path::PathBuf::from(dir?), actual.join("new/children"));
    assert_eq!(std::path::PathBuf::from(file?), actual.join("SKILL.md"));
    Ok(())
}

#[test]
fn relative_file_without_absolute_cwd_fails() {
    use skill_issue_harness::{PayloadError, protocol::canonical_file};

    // Arrange
    let path = "SKILL.md";

    // Act
    let result = canonical_file(path, Some("relative"));

    // Assert
    assert_eq!(result, Err(PayloadError::InvalidField("absolute cwd")));
}
