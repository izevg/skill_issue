use std::{env, path::PathBuf};

use skill_issue_application::ApplicationError;

/// Central configuration and local storage paths for the composition root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_file: PathBuf,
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
        Ok(Self {
            config_file: config.join("config.toml"),
            state_db: absolute_env("SKILL_ISSUE_DB").unwrap_or_else(|| data_dir.join("state.db")),
            backups_dir: data_dir.join("backups"),
            data_dir,
            cache_dir,
            global_skill_root: home.join(".agents"),
        })
    }

    pub fn scorer_cache_db(&self) -> PathBuf {
        self.cache_dir.join("scorer/scores.sqlite3")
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
fn platform_paths(home: &std::path::Path) -> (PathBuf, PathBuf, PathBuf) {
    let local = absolute_env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData/Local"));
    let config = absolute_env("APPDATA").unwrap_or_else(|| local.clone());
    let data = local.join("skill-issue");
    (config.join("skill-issue"), data.clone(), data.join("cache"))
}
