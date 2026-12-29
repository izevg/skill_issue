use std::path::Path;

use skill_issue_application::ApplicationError;

use super::{Node, backups, walk};
use crate::config::ensure_disjoint_from_cache;

/// Removes older repair revisions. Setup journals follow the setup lifecycle.
pub fn prune_backups(root: &Path, cache: &Path) -> Result<usize, ApplicationError> {
    ensure_disjoint_from_cache(root, cache, "backups_dir")?;
    let Some(repair) = repair_directory(root)? else {
        return Ok(0);
    };
    let mut removed = 0;
    for scope in walk::list(&repair)? {
        removed += prune_scope(&directory(&repair, &scope)?, root, cache)?;
    }
    Ok(removed)
}

fn repair_directory(root: &Path) -> Result<Option<Node>, ApplicationError> {
    if !root.try_exists().map_err(backups::io)? {
        return Ok(None);
    }
    let root = Node::anchor(root)?;
    if !walk::list(&root)?.iter().any(|name| name == "repair") {
        return Ok(None);
    }
    directory(&root, "repair").map(Some)
}

fn directory(parent: &Node, name: &str) -> Result<Node, ApplicationError> {
    match walk::lookup(parent, name)? {
        walk::Entry::Node(node) if node.is_dir && node.id.dev == parent.id.dev => Ok(node),
        _ => Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            detail: "Invalid backup directory".into(),
        }),
    }
}

fn prune_scope(scope: &Node, root: &Path, cache: &Path) -> Result<usize, ApplicationError> {
    let mut removed = 0;
    for name in walk::list(scope)? {
        let node = directory(scope, &name)?;
        let canonical_root = Node::anchor(root)?;
        let relative = node
            .path
            .strip_prefix(&canonical_root.path)
            .map_err(backups::io)?;
        let destination = backups::Destination::open(root, root.join(relative), cache)?;
        if destination.node.id != node.id {
            return Err(ApplicationError::PreImageMismatch(
                "Backup directory changed".into(),
            ));
        }
        removed += prune_skill(&destination, cache)?;
    }
    Ok(removed)
}

fn prune_skill(
    destination: &backups::Destination,
    cache: &Path,
) -> Result<usize, ApplicationError> {
    let _lock = destination.node.write_lock(false)?;
    let mut revisions = walk::list(&destination.node)?
        .into_iter()
        .filter_map(|name| name.strip_suffix(".meta.json").map(str::to_owned))
        .map(|id| {
            destination
                .manifest(&id)
                .map(|manifest| (manifest.created_at_ms, id))
        })
        .collect::<Result<Vec<_>, _>>()?;
    revisions.sort_unstable_by(|a, b| b.cmp(a));
    let mut removed = 0;
    for (_, id) in revisions.into_iter().skip(10) {
        destination.revalidate(cache)?;
        remove_pair(&destination.node, &id)?;
        removed += 1;
    }
    Ok(removed)
}

#[cfg(unix)]
fn remove_pair(parent: &Node, id: &str) -> Result<(), ApplicationError> {
    use rustix::fs::{AtFlags, unlinkat};

    unlinkat(
        &parent.file,
        format!("{id}.meta.json").as_str(),
        AtFlags::empty(),
    )
    .map_err(backups::io)?;
    unlinkat(&parent.file, format!("{id}.bak").as_str(), AtFlags::empty()).map_err(backups::io)?;
    parent.file.sync_all().map_err(backups::io)
}

#[cfg(windows)]
use walk::remove_pair;
