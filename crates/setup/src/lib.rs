//! Non-destructive, guarded setup and removal of harness integrations.
#![forbid(unsafe_code)]

pub mod companions;
pub mod io;
pub mod library_isolate;
mod merge;
mod target;

pub use companions::{
    DEFAULT_T3_PORT, Editor, export_orca_plugin, install_bundle_files, install_editor_extension,
    install_t3, print_t3_json, remove_bundle_files, uninstall_editor_extension,
    uninstall_orca_plugin, uninstall_t3,
};
pub use io::{Env, Scope, apply_setup, apply_uninstall, detect, plan_setup, plan_uninstall};
pub use library_isolate::{apply_library_isolate, plan_library_isolate, restore_library_isolate};
pub use skill_issue_harness::{ALL_HARNESSES, HarnessId};
pub use target::{Program, owns_hook_command};

use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("CONFIG_PARSE_FAILED at {path}: {reason}")]
    Parse { path: PathBuf, reason: String },
    #[error("INVALID_FILE_TYPE at {0}")]
    InvalidFileType(PathBuf),
    #[error("PATH_TRAVERSAL at {0}")]
    InvalidPath(PathBuf),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("PRE_IMAGE_MISMATCH at {path}: expected {expected}, found {actual}")]
    PreImage {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    #[error("POST_IMAGE_MISMATCH at {0}")]
    PostImage(PathBuf),
    #[error("{mismatch}; archiving the conflicting image failed: {archive}")]
    ConflictArchive {
        mismatch: Box<Self>,
        archive: Box<Self>,
    },
    #[error("GUARDED_WRITE_REQUIRED: confirm maintenance with the plan ID and expected SHA-256")]
    GuardRequired,
    #[error("PLAN_ID_MISMATCH: the selected operation does not match the plan")]
    PlanMismatch,
    #[error("locally modified plugin at {0}; use force to remove it")]
    ModifiedPlugin(PathBuf),
    #[error("conflicting entry at {0}; move it before installing")]
    Conflict(PathBuf),
    #[error("{0} is supported only at user scope")]
    UserScopeOnly(&'static str),
    #[error("a home directory is required for this operation")]
    NoHome,
    #[error("durable setup storage is required for this operation")]
    NoDataDir,
    #[error("invalid program: use a path to skill-issue or skill-issue.exe")]
    InvalidProgram,
    #[error("invalid fixed dashboard port")]
    InvalidPort,
    #[error("BACKUP_NOT_FOUND: {0}")]
    BackupNotFound(String),
    #[error("failed to roll back {operation}: {rollback}")]
    Rollback {
        operation: Box<Self>,
        rollback: Box<Self>,
    },
}

impl SetupError {
    pub(crate) fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn parse(path: &Path, reason: impl ToString) -> Self {
        Self::Parse {
            path: path.into(),
            reason: reason.to_string(),
        }
    }
}

pub type Result<T> = std::result::Result<T, SetupError>;
