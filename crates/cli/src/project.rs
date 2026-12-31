//! Shared canonical Git project-root and worktree resolver.

#[cfg(test)]
#[path = "project/tests.rs"]
mod tests;

use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) struct GitScope {
    pub project_root: PathBuf,
    pub worktree_root: PathBuf,
}

pub(crate) struct GitScopeError {
    pub stage: &'static str,
    pub kind: io::ErrorKind,
}

impl GitScopeError {
    fn new(stage: &'static str, kind: io::ErrorKind) -> Self {
        Self { stage, kind }
    }
}

pub(crate) fn resolve_git_scope(path: &Path) -> Result<GitScope, GitScopeError> {
    let canonical = stage("workspace", dunce::canonicalize(path))?;
    resolve_canonical_scope(&canonical)
}

pub(crate) fn resolve_project_root(path: &Path) -> io::Result<PathBuf> {
    let canonical = dunce::canonicalize(path)?;
    Ok(match resolve_canonical_scope(&canonical) {
        Ok(scope) => scope.project_root,
        Err(_) => fallback_root(&canonical),
    })
}

pub(crate) fn normalize_project_key(raw: &str) -> String {
    match resolve_git_scope(Path::new(raw)) {
        Ok(scope) => scope
            .project_root
            .into_os_string()
            .into_string()
            .unwrap_or_else(|_| raw.to_owned()),
        Err(_) => raw.to_owned(),
    }
}

fn resolve_canonical_scope(canonical: &Path) -> Result<GitScope, GitScopeError> {
    for ancestor in canonical.ancestors() {
        let dot_git = ancestor.join(".git");
        let meta = match fs::symlink_metadata(&dot_git) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(GitScopeError::new("git_metadata", err.kind())),
            Ok(meta) => meta,
        };
        return git_entry_scope(ancestor, &dot_git, meta);
    }
    Ok(GitScope {
        project_root: canonical.to_path_buf(),
        worktree_root: canonical.to_path_buf(),
    })
}

fn fallback_root(canonical: &Path) -> PathBuf {
    for ancestor in canonical.ancestors() {
        if fs::symlink_metadata(ancestor.join(".git")).is_ok() {
            return ancestor.to_path_buf();
        }
    }
    canonical.to_path_buf()
}

fn git_entry_scope(
    root: &Path,
    dot_git: &Path,
    meta: fs::Metadata,
) -> Result<GitScope, GitScopeError> {
    let worktree_root = root.to_path_buf();
    let project_root = if meta.is_dir() {
        worktree_root.clone()
    } else if meta.is_file() {
        resolve_worktree_project(dot_git, root)?
    } else {
        return Err(GitScopeError::new(
            "git_metadata",
            io::ErrorKind::InvalidData,
        ));
    };
    Ok(GitScope {
        project_root,
        worktree_root,
    })
}

fn stage<T>(name: &'static str, result: io::Result<T>) -> Result<T, GitScopeError> {
    result.map_err(|error| GitScopeError::new(name, error.kind()))
}

fn resolve_worktree_project(
    dot_git: &Path,
    worktree_root: &Path,
) -> Result<PathBuf, GitScopeError> {
    let text = stage("git_file_read", fs::read_to_string(dot_git))?;
    let raw = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("gitdir:"))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| GitScopeError::new("git_file_read", io::ErrorKind::InvalidData))?;
    let gitdir = stage("gitdir", dunce::canonicalize(worktree_root.join(raw)))?;
    let common = worktree_common_dir(&gitdir)?;
    if common.file_name().is_some_and(|name| name == ".git") {
        common
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| GitScopeError::new("commondir", io::ErrorKind::InvalidData))
    } else {
        Ok(common)
    }
}

fn worktree_common_dir(gitdir: &Path) -> Result<PathBuf, GitScopeError> {
    match fs::read_to_string(gitdir.join("commondir")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => gitdir
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .ok_or_else(|| GitScopeError::new("commondir", io::ErrorKind::InvalidData)),
        result => {
            let rel = stage("commondir_read", result)?;
            if rel.trim().is_empty() {
                return Err(GitScopeError::new(
                    "commondir_read",
                    io::ErrorKind::InvalidData,
                ));
            }
            stage("commondir", dunce::canonicalize(gitdir.join(rel.trim())))
        }
    }
}
