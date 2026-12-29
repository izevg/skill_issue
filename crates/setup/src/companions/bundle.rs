use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::io::plan::{Change, Operation, Plan, apply_confirmed};
use crate::io::storage::{Snapshot, canonical_target, checked_child, metadata};
use crate::{Result, SetupError};

pub(super) type Bundle<'a> = &'a [(&'a str, &'a [u8])];

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Install,
    Remove { force: bool },
}

pub fn install_bundle_files(root: &Path, files: Bundle<'_>) -> Result<()> {
    apply_bundle(root, files, Mode::Install, None)
}

pub fn remove_bundle_files(root: &Path, files: Bundle<'_>, force: bool) -> Result<()> {
    apply_bundle(root, files, Mode::Remove { force }, None)
}

/// Export the Orca bundle. The host registers the exported directory separately.
pub fn export_orca_plugin(root: &Path, files: Bundle<'_>) -> Result<()> {
    install_bundle_files(root, files)
}

pub fn uninstall_orca_plugin(root: &Path, files: Bundle<'_>, force: bool) -> Result<()> {
    remove_bundle_files(root, files, force)
}

pub(super) fn apply_bundle(
    root: &Path,
    files: Bundle<'_>,
    mode: Mode,
    data_dir: Option<PathBuf>,
) -> Result<()> {
    let root = bundle_root(root)?;
    let (changes, prune) = bundle_changes(&root, files, mode)?;
    let operation = match mode {
        Mode::Install => Operation::CompanionInstall,
        Mode::Remove { .. } => Operation::CompanionUninstall,
    };
    let plan =
        Plan::build(operation, "plugin bundle".into(), changes, data_dir)?.with_pruned_dirs(prune);
    apply_confirmed(&plan)
}

pub(super) fn bundle_root(root: &Path) -> Result<PathBuf> {
    if metadata(root)?.is_some_and(|entry| !entry.is_dir()) {
        return Err(SetupError::InvalidFileType(root.into()));
    }
    canonical_target(root)
}

pub(super) fn bundle_changes(
    root: &Path,
    files: Bundle<'_>,
    mode: Mode,
) -> Result<(Vec<Change>, Vec<PathBuf>)> {
    let mut visited = BTreeSet::new();
    let mut edits = Vec::new();
    let mut prune = Vec::new();
    for (name, bytes) in files {
        let path = checked_child(root, Path::new(name))?;
        if path == root || !visited.insert(path.clone()) {
            return Err(SetupError::InvalidPath(path));
        }
        let live = Snapshot::read(&path)?;
        let after = bundle_after(&path, &live, bytes, mode)?;
        if let Some(change) = Change::new(path.clone(), live, after, false)? {
            edits.push(change);
            if matches!(mode, Mode::Remove { .. }) {
                prune.extend(
                    path.ancestors()
                        .skip(1)
                        .take_while(|dir| dir.starts_with(root))
                        .map(Path::to_path_buf),
                );
            }
        }
    }
    Ok((edits, prune))
}

fn bundle_after(path: &Path, live: &Snapshot, bytes: &[u8], mode: Mode) -> Result<Option<Vec<u8>>> {
    let local_change = live
        .bytes
        .as_deref()
        .is_some_and(|existing| existing != bytes);
    match mode {
        Mode::Install if local_change => Err(SetupError::Conflict(path.into())),
        Mode::Install => Ok(Some(bytes.to_vec())),
        Mode::Remove { force: false } if local_change => {
            Err(SetupError::ModifiedPlugin(path.into()))
        }
        Mode::Remove { .. } => Ok(None),
    }
}
