use skill_issue_harness::{
    PayloadError,
    protocol::{canonical_dir, canonical_file},
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(unix)]
#[test]
fn resolves_longest_directory_prefix_and_preserves_final_file_symlink()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{fs, os::unix::fs::symlink};

    // Arrange
    let guard = Scratch::create()?;
    let scratch = dunce::canonicalize(&guard.0)?;
    let actual = scratch.join("actual");
    fs::create_dir(&actual)?;
    symlink(&actual, scratch.join("prefix"))?;
    symlink("missing", actual.join("SKILL.md"))?;
    let cwd = scratch.to_str().ok_or("test path is not UTF-8")?;

    // Act
    let dir = canonical_dir("prefix/new/children", Some(cwd));
    let file = canonical_file("prefix/SKILL.md", Some(cwd));

    // Assert
    assert_eq!(std::path::PathBuf::from(dir?), actual.join("new/children"));
    assert_eq!(std::path::PathBuf::from(file?), actual.join("SKILL.md"));
    Ok(())
}

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn create() -> Result<Self, Box<dyn std::error::Error>> {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "skill-issue-hook-path-{}-{nonce}-{id}",
            std::process::id()
        ));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn cwd(&self) -> Result<&str, Box<dyn std::error::Error>> {
        self.0
            .to_str()
            .ok_or_else(|| "test path is not UTF-8".into())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("could not clean hook path fixture: {error}");
        }
    }
}

#[test]
fn relative_file_without_absolute_cwd_fails() {
    // Arrange
    let path = "SKILL.md";

    // Act
    let result = canonical_file(path, Some("relative"));

    // Assert
    assert_eq!(result, Err(PayloadError::InvalidField("absolute cwd")));
}

#[test]
fn empty_directory_path_is_invalid_even_with_a_working_directory()
-> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let scratch = Scratch::create()?;
    let cwd = scratch.cwd()?;

    // Act
    let result = canonical_dir("", Some(cwd));

    // Assert
    assert_eq!(result, Err(PayloadError::InvalidPath));
    Ok(())
}

#[test]
fn file_path_with_nul_byte_is_invalid() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let scratch = Scratch::create()?;
    let cwd = scratch.cwd()?;

    // Act
    let result = canonical_file("bad\0name", Some(cwd));

    // Assert
    assert_eq!(result, Err(PayloadError::InvalidPath));
    Ok(())
}

#[cfg(unix)]
#[test]
fn directory_resolution_preserves_a_symlink_leaf_pointing_to_a_regular_file()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{fs, os::unix::fs::symlink, path::PathBuf};

    // Arrange
    let scratch = Scratch::create()?;
    let parent = scratch.0.join("parent");
    fs::create_dir(&parent)?;
    fs::write(parent.join("target.txt"), b"fixture")?;
    symlink("target.txt", parent.join("leaf"))?;
    symlink("parent", scratch.0.join("alias"))?;
    let expected = dunce::canonicalize(&parent)?.join("leaf");
    let cwd = scratch.cwd()?;

    // Act
    let result = canonical_dir("alias/leaf", Some(cwd));

    // Assert
    assert_eq!(result.map(PathBuf::from), Ok(expected));
    Ok(())
}

#[cfg(unix)]
#[test]
fn directory_resolution_rejects_a_symlink_loop() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;

    // Arrange
    let scratch = Scratch::create()?;
    symlink("loop_b", scratch.0.join("loop_a"))?;
    symlink("loop_a", scratch.0.join("loop_b"))?;
    let cwd = scratch.cwd()?;

    // Act
    let result = canonical_dir("loop_a", Some(cwd));

    // Assert
    assert_eq!(result, Err(PayloadError::InvalidPath));
    Ok(())
}
