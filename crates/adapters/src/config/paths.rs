use std::{
    env, io,
    path::{Component, Path, PathBuf},
};

#[cfg(unix)]
use std::fs;

use skill_issue_application::ApplicationError;

/// Central configuration and local storage paths for the composition root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_file: PathBuf,
    pub aliases_file: PathBuf,
    pub state_db: PathBuf,
    pub data_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub global_skill_root: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Result<Self, ApplicationError> {
        let home = env::home_dir().ok_or_else(|| {
            ApplicationError::IoError("Cannot determine the operator's home directory".into())
        })?;
        let (config, data, cache) = platform_paths(&home);
        let data_dir = absolute_env("SKILL_ISSUE_DATA_DIR").unwrap_or(data);
        let cache_dir = absolute_env("SKILL_ISSUE_CACHE_DIR").unwrap_or(cache);
        let paths = Self {
            config_file: config.join("config.toml"),
            aliases_file: config.join("aliases.toml"),
            state_db: absolute_env("SKILL_ISSUE_DB").unwrap_or_else(|| data_dir.join("state.db")),
            backups_dir: data_dir.join("backups"),
            data_dir,
            cache_dir,
            global_skill_root: home.join(".agents"),
        };
        paths.validate_storage_separation()?;
        Ok(paths)
    }

    /// Refuses overlapping or nested persistent state/backups inside disposable cache (`M13`).
    pub fn validate_storage_separation(&self) -> Result<(), ApplicationError> {
        ensure_not_inside_cache(&self.data_dir, &self.cache_dir, "data_dir")?;
        ensure_disjoint_from_cache(&self.backups_dir, &self.cache_dir, "backups_dir")?;
        ensure_disjoint_from_cache(&self.state_db, &self.cache_dir, "state_db")
    }

    pub fn scorer_cache_db(&self) -> PathBuf {
        self.cache_dir.join("scorer/scores.sqlite3")
    }
}

/// Resolves the longest existing ancestor canonically and normalizes remaining lexical segments.
pub fn resolve_canonical_prefix(path: &Path) -> Result<PathBuf, ApplicationError> {
    if !path.is_absolute() {
        return Err(ApplicationError::InvalidArgs(
            "Configured storage paths must be absolute".into(),
        ));
    }
    let mut suffix = Vec::new();
    let mut cursor = path;
    loop {
        match dunce::canonicalize(cursor) {
            Ok(mut resolved) => {
                for seg in suffix.into_iter().rev() {
                    push_normalized(&mut resolved, seg)?;
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name() else {
                    return Err(ApplicationError::IoError(error.to_string()));
                };
                suffix.push(name.to_os_string());
                let Some(parent) = cursor.parent() else {
                    return Err(ApplicationError::IoError(error.to_string()));
                };
                cursor = parent;
            }
            Err(error) => return Err(ApplicationError::IoError(error.to_string())),
        }
    }
}

fn push_normalized(base: &mut PathBuf, seg: std::ffi::OsString) -> Result<(), ApplicationError> {
    let part = PathBuf::from(&seg);
    match part.components().next() {
        Some(Component::Normal(_)) => {
            base.push(seg);
            Ok(())
        }
        _ => Err(ApplicationError::InvalidArgs(
            "Storage path contains invalid segments".into(),
        )),
    }
}

/// Verifies `durable` is neither equal to nor inside disposable `cache_dir` (allowing Windows
/// sibling layout where `cache_dir = data_dir/cache` while `backups_dir = data_dir/backups`).
pub fn ensure_not_inside_cache(
    durable: &Path,
    cache_dir: &Path,
    label: &str,
) -> Result<(), ApplicationError> {
    let dur = resolve_canonical_prefix(durable)?;
    let cache = resolve_canonical_prefix(cache_dir)?;
    if dur.starts_with(&cache) || same_existing_dir(&dur, &cache)? {
        return Err(ApplicationError::InvalidArgs(format!(
            "Persistent {label} must not overlap disposable cache directory"
        )));
    }
    Ok(())
}

/// Verifies `durable` and disposable `cache_dir` are completely disjoint in both directions.
pub fn ensure_disjoint_from_cache(
    durable: &Path,
    cache_dir: &Path,
    label: &str,
) -> Result<(), ApplicationError> {
    let dur = resolve_canonical_prefix(durable)?;
    let cache = resolve_canonical_prefix(cache_dir)?;
    if dur.starts_with(&cache) || cache.starts_with(&dur) || same_existing_dir(&dur, &cache)? {
        return Err(ApplicationError::InvalidArgs(format!(
            "Persistent {label} must be disjoint from disposable cache directory"
        )));
    }
    Ok(())
}

fn same_existing_dir(a: &Path, b: &Path) -> Result<bool, ApplicationError> {
    if !a
        .try_exists()
        .map_err(|e| ApplicationError::IoError(e.to_string()))?
        || !b
            .try_exists()
            .map_err(|e| ApplicationError::IoError(e.to_string()))?
    {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ma = fs::metadata(a).map_err(|e| ApplicationError::IoError(e.to_string()))?;
        let mb = fs::metadata(b).map_err(|e| ApplicationError::IoError(e.to_string()))?;
        Ok(ma.dev() == mb.dev() && ma.ino() == mb.ino())
    }
    #[cfg(windows)]
    {
        same_file::is_same_file(a, b).map_err(|e| ApplicationError::IoError(e.to_string()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(ApplicationError::IoError(
            "Storage identity verification requires Unix or Windows".into(),
        ))
    }
}

fn absolute_env(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

#[cfg(not(windows))]
fn platform_paths(home: &std::path::Path) -> (PathBuf, PathBuf, PathBuf) {
    let app = |key, fallback| {
        absolute_env(key)
            .unwrap_or_else(|| home.join(fallback))
            .join("skill-issue")
    };
    (
        app("XDG_CONFIG_HOME", ".config"),
        app("XDG_DATA_HOME", ".local/share"),
        app("XDG_CACHE_HOME", ".cache"),
    )
}

#[cfg(windows)]
use windows_platform_paths as platform_paths;

#[cfg(windows)]
fn windows_platform_paths(home: &std::path::Path) -> (PathBuf, PathBuf, PathBuf) {
    let local = absolute_env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData/Local"));
    let config = absolute_env("APPDATA").unwrap_or_else(|| local.clone());
    let data = local.join("skill-issue");
    (config.join("skill-issue"), data.clone(), data.join("cache"))
}
