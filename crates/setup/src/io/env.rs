use std::path::{Path, PathBuf};

use crate::{HarnessId, Result, SetupError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Project,
    User,
}

impl Scope {
    pub const fn default_for(harness: HarnessId) -> Self {
        match harness {
            HarnessId::Kimi | HarnessId::Hermes | HarnessId::Openclaw => Self::User,
            _ => Self::Project,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Env {
    pub home: Option<PathBuf>,
    pub xdg_config: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    pub hermes_home: Option<PathBuf>,
    pub pi_dir: Option<PathBuf>,
    pub openclaw_dir: Option<PathBuf>,
    pub openclaw_home: Option<PathBuf>,
    pub vscode_dir: Option<PathBuf>,
    pub cursor_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
}

impl Env {
    pub fn from_process() -> Self {
        let home = variable("HOME").or_else(|| variable("USERPROFILE"));
        let data_dir = variable("XDG_DATA_HOME")
            .or_else(|| cfg!(windows).then(|| variable("LOCALAPPDATA")).flatten())
            .or_else(|| home.as_ref().map(|path| path.join(".local/share")))
            .map(|path| path.join("skill-issue"));
        Self {
            home,
            xdg_config: variable("XDG_CONFIG_HOME"),
            codex_home: variable("CODEX_HOME"),
            hermes_home: variable("HERMES_HOME"),
            pi_dir: variable("PI_CODING_AGENT_DIR"),
            openclaw_dir: variable("OPENCLAW_STATE_DIR"),
            openclaw_home: variable("OPENCLAW_HOME"),
            vscode_dir: variable("VSCODE_EXTENSIONS_DIR"),
            cursor_dir: variable("CURSOR_EXTENSIONS_DIR"),
            data_dir,
        }
    }

    pub(crate) fn home(&self) -> Result<&Path> {
        self.home.as_deref().ok_or(SetupError::NoHome)
    }

    pub(crate) fn home_or(&self, value: &Option<PathBuf>, relative: &str) -> Result<PathBuf> {
        match value {
            Some(path) => Ok(path.clone()),
            None => Ok(self.home()?.join(relative)),
        }
    }

    pub(crate) fn hermes_dir(&self) -> Result<PathBuf> {
        self.home_or(&self.hermes_home, ".hermes")
    }

    pub(crate) fn codex_dir(&self) -> Result<PathBuf> {
        self.home_or(&self.codex_home, ".codex")
    }

    pub(crate) fn opencode_dir(&self) -> Result<PathBuf> {
        Ok(self.home_or(&self.xdg_config, ".config")?.join("opencode"))
    }

    pub(crate) fn openclaw_dir(&self) -> Result<PathBuf> {
        if let Some(path) = &self.openclaw_dir {
            return Ok(path.clone());
        }
        self.home_or(&self.openclaw_home, "")
            .map(|root| root.join(".openclaw"))
    }
}

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
