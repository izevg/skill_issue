use std::fs;
use std::path::{Path, PathBuf};

use super::env::{Env, Scope};
use super::paths::{files, native_roots};
use super::storage::{Snapshot, metadata};
use crate::{ALL_HARNESSES, HarnessId, Result, SetupError};

pub const DIVERGENT_SKILL_ROOT: &str = "DIVERGENT_SKILL_ROOT";

#[derive(Debug)]
pub struct Detection {
    pub harness: HarnessId,
    pub project: Vec<DetectedFile>,
    pub user: Vec<DetectedFile>,
    pub divergent_skill_roots: Vec<PathBuf>,
    pub project_diagnostic: Option<String>,
    pub user_diagnostic: Option<String>,
}

#[derive(Debug)]
pub struct DetectedFile {
    pub path: PathBuf,
    pub exists: bool,
    pub configured: bool,
    pub diagnostic: Option<String>,
}

impl Detection {
    pub fn installed(&self, scope: Scope) -> bool {
        let files = match scope {
            Scope::Project => &self.project,
            Scope::User => &self.user,
        };
        if matches!(self.harness, HarnessId::Codex | HarnessId::ZCode) {
            return files.iter().any(|file| file.configured);
        }
        !files.is_empty() && files.iter().all(|file| file.configured)
    }
}

pub fn detect(env: &Env, project: &Path) -> Result<Vec<Detection>> {
    ALL_HARNESSES
        .into_iter()
        .map(|id| detect_harness(env, project, id))
        .collect()
}

fn detect_harness(env: &Env, project: &Path, harness: HarnessId) -> Result<Detection> {
    let (project_files, project_diagnostic) = scope_status(env, project, harness, Scope::Project);
    let (user_files, user_diagnostic) = scope_status(env, project, harness, Scope::User);
    let mut divergent_skill_roots = divergent(env, project, harness, Scope::Project)?;
    divergent_skill_roots.extend(divergent(env, project, harness, Scope::User)?);
    divergent_skill_roots.sort_unstable();
    divergent_skill_roots.dedup();
    Ok(Detection {
        harness,
        project: project_files,
        user: user_files,
        divergent_skill_roots,
        project_diagnostic,
        user_diagnostic,
    })
}

fn scope_status(
    env: &Env,
    project: &Path,
    id: HarnessId,
    scope: Scope,
) -> (Vec<DetectedFile>, Option<String>) {
    match configured_files(env, project, id, scope) {
        Ok(files) => (files, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    }
}

fn configured_files(
    env: &Env,
    project: &Path,
    id: HarnessId,
    scope: Scope,
) -> Result<Vec<DetectedFile>> {
    let files = match files(env, project, id, scope, true) {
        Ok(files) => files,
        Err(SetupError::NoHome | SetupError::UserScopeOnly(_)) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    files
        .into_iter()
        .map(|file| {
            let live = Snapshot::read(&file.path)?;
            let (configured, diagnostic) =
                match super::config_owned_at(&file.path, &live, file.contents) {
                    Ok(configured) => (configured, None),
                    Err(error) => (false, Some(error.to_string())),
                };
            Ok(DetectedFile {
                path: file.path,
                exists: live.bytes.is_some(),
                configured,
                diagnostic,
            })
        })
        .collect()
}

pub(super) fn divergent(
    env: &Env,
    project: &Path,
    id: HarnessId,
    scope: Scope,
) -> Result<Vec<PathBuf>> {
    let mut divergent = Vec::new();
    let roots = match native_roots(env, project, id, scope) {
        Ok(roots) => roots,
        Err(SetupError::NoHome) => return Ok(divergent),
        Err(error) => return Err(error),
    };
    for root in roots {
        if !native_leaf_files(env, &root)?.is_empty() {
            divergent.push(root);
        }
    }
    Ok(divergent)
}

pub(crate) fn native_leaf_files(env: &Env, root: &Path) -> Result<Vec<PathBuf>> {
    let Some(entry) = metadata(root)? else {
        return Ok(Vec::new());
    };
    if !entry.is_dir() || entry.is_symlink() {
        return Ok(Vec::new());
    }
    let root = dunce::canonicalize(root).map_err(|error| SetupError::io(root, error))?;
    if canonical_skill_library(env)?.is_some_and(|library| root.starts_with(library)) {
        return Ok(Vec::new());
    }
    let mut leaves = list_leaves(&root)?;
    leaves.sort_unstable();
    Ok(leaves)
}

pub(crate) fn canonical_skill_library(env: &Env) -> Result<Option<PathBuf>> {
    let Some(home) = &env.home else {
        return Ok(None);
    };
    let library = home.join(".agents");
    if metadata(&library)?.is_none() {
        return Ok(None);
    }
    let library = dunce::canonicalize(&library).map_err(|error| SetupError::io(&library, error))?;
    Ok(Some(library))
}

fn list_leaves(root: &Path) -> Result<Vec<PathBuf>> {
    let mut leaves = Vec::new();
    for entry in fs::read_dir(root).map_err(|error| SetupError::io(root, error))? {
        let entry = entry.map_err(|error| SetupError::io(root, error))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| SetupError::io(&path, error))?;
        if !kind.is_dir() || entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let skill = path.join("SKILL.md");
        if metadata(&skill)?.is_some_and(|entry| entry.is_file()) {
            leaves.push(skill);
        }
    }
    Ok(leaves)
}
