use std::path::Path;

#[cfg(unix)]
use std::{fs, process::Command};

use super::*;

pub(super) fn layout(root: &Path) -> AppPaths {
    AppPaths {
        config_file: root.join("config.toml"),
        aliases_file: root.join("aliases.toml"),
        state_db: root.join("data/state.db"),
        data_dir: root.join("data"),
        backups_dir: root.join("data/backups"),
        cache_dir: root.join("cache"),
        global_skill_root: root.join(".agents"),
    }
}

#[test]
fn cache_must_not_contain_persistent_storage() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let cache = dir.path().join("cache");
    let data = cache.join("data");
    // Act
    let result = ensure_not_inside_cache(&data, &cache, "data");
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[test]
fn disposable_cache_cannot_be_a_child_of_durable_backups() -> Result<(), Box<dyn std::error::Error>>
{
    // Arrange
    let dir = tempfile::tempdir()?;
    let backups = dir.path().join("backups");
    let cache = backups.join("cache");
    // Act
    let result = ensure_disjoint_from_cache(&backups, &cache, "backups");
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[cfg(unix)]
#[test]
fn disjoint_paths_cannot_refer_to_the_same_inode() -> std::io::Result<()> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("durable");
    let alias = dir.path().join("disposable");
    fs::write(&data, b"state")?;
    fs::hard_link(&data, &alias)?;
    // Act
    let result = ensure_not_inside_cache(&data, &alias, "state");
    // Assert
    assert!(matches!(result, Err(ApplicationError::InvalidArgs(_))));
    Ok(())
}

#[cfg(unix)]
#[test]
fn canonical_prefix_does_not_treat_a_non_directory_as_missing() -> std::io::Result<()> {
    // Arrange
    let file = tempfile::NamedTempFile::new()?;
    let invalid_path = file.path().join("state.db");
    // Act
    let result = resolve_canonical_prefix(&invalid_path);
    // Assert
    assert!(matches!(result, Err(ApplicationError::IoError(_))));
    Ok(())
}

#[test]
fn scorer_db_lives_below_the_disposable_cache() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let dir = tempfile::tempdir()?;
    let paths = layout(dir.path());
    // Act
    let actual = paths.scorer_cache_db();
    // Assert
    assert_eq!(actual, dir.path().join("cache/scorer/scores.sqlite3"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn discovery_uses_absolute_xdg_directories() -> std::io::Result<()> {
    // Arrange
    let dir = tempfile::tempdir()?;
    // Act
    let output = Command::new(env::current_exe()?)
        .args([
            "--exact",
            "config::tests::paths::discovery_child",
            "--ignored",
        ])
        .env("WAVE_DISCOVERY_ROOT", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .env("XDG_DATA_HOME", dir.path().join("data"))
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .env_remove("SKILL_ISSUE_DATA_DIR")
        .env_remove("SKILL_ISSUE_CACHE_DIR")
        .env_remove("SKILL_ISSUE_DB")
        .output()?;
    // Assert
    assert!(output.status.success(), "{output:?}");
    Ok(())
}

#[cfg(unix)]
#[test]
#[ignore = "launched in an isolated environment by discovery_uses_absolute_xdg_directories"]
fn discovery_child() -> Result<(), Box<dyn std::error::Error>> {
    // Arrange
    let root = PathBuf::from(
        env::var_os("WAVE_DISCOVERY_ROOT").ok_or("missing discovery child environment")?,
    );
    // Act
    let paths = AppPaths::discover()?;
    // Assert
    assert_eq!(
        paths.config_file,
        root.join("config/skill-issue/config.toml")
    );
    assert_eq!(paths.data_dir, root.join("data/skill-issue"));
    assert_eq!(paths.cache_dir, root.join("cache/skill-issue"));
    Ok(())
}
