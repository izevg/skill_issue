use std::{
    fs,
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use skill_issue_application::{
    ApplicationError,
    ports::{BackupCreateRequest, GuardedReplaceRequest, SkillFileTarget},
};
use skill_issue_domain::safety::FileImage;

use super::{Node, SKILL_LIMIT, walk};
use crate::{config::ensure_disjoint_from_cache, digest::sha256_hex};

#[derive(Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Manifest {
    pub(super) backup_id: String,
    pub(super) scope_root_id: String,
    pub(super) skill_id: String,
    pub(super) canonical_path: PathBuf,
    pub(super) pre_image_sha256: String,
    pub(super) post_image_sha256: String,
    pub(super) created_at_ms: u64,
}

fn component(name: &str) -> Result<String, ApplicationError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0', '%']) {
        return Err(ApplicationError::InvalidArgs(
            "Invalid backup path segment".into(),
        ));
    }
    Ok(name.replace(':', "%3A"))
}

pub(super) fn io(error: impl std::fmt::Display) -> ApplicationError {
    ApplicationError::IoError(error.to_string())
}

pub(super) fn folder(
    root: &Path,
    category: &str,
    target: &SkillFileTarget,
) -> Result<PathBuf, ApplicationError> {
    if !root.is_absolute() {
        return Err(ApplicationError::InvalidArgs(
            "Backup directory must be absolute".into(),
        ));
    }
    match category {
        "repair" => Ok(root
            .join(category)
            .join(component(&target.scope_root_id)?)
            .join(component(&target.skill_id)?)),
        "setup" => Ok(root.join(category).join(component(&target.skill_id)?)),
        _ => Err(ApplicationError::InvalidArgs(
            "Unknown backup category".into(),
        )),
    }
}

fn cache_node(path: &Path) -> Result<Option<Node>, ApplicationError> {
    // A dangling symlink or a non-directory is not an absent cache.
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => {
                let node = Node::anchor(ancestor)?;
                return Ok((ancestor == path).then_some(node));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(io(e)),
        }
    }
    Err(io("Cannot identify cache directory"))
}

pub(super) struct Destination {
    pub(super) node: Node,
    folder: PathBuf,
}

impl Destination {
    fn prepare(folder: PathBuf, cache: &Path) -> Result<Self, ApplicationError> {
        ensure_disjoint_from_cache(&folder, cache, "backup_destination")?;
        fs::create_dir_all(&folder).map_err(io)?;
        Self::open(folder, cache)
    }

    pub(super) fn manifest(&self, backup_id: &str) -> Result<Manifest, ApplicationError> {
        if !backup_id.ends_with(&self.identity_suffix()) {
            return Err(changed_directory());
        }
        let bytes = self.read(&format!("{backup_id}.meta.json"), 64 * 1024)?;
        serde_json::from_slice(&bytes).map_err(io)
    }

    pub(super) fn open(folder: PathBuf, cache: &Path) -> Result<Self, ApplicationError> {
        let node = Node::anchor(&folder)?;
        ensure_disjoint_from_cache(&node.path, cache, "backup_destination")?;
        if let Some(disposable) = cache_node(cache)? {
            check_ancestry(&node, &disposable)?;
            check_ancestry(&disposable, &node)?;
        }
        Ok(Self { node, folder })
    }

    fn identity_suffix(&self) -> String {
        format!("-{:x}-{:x}", self.node.id.dev, self.node.id.ino)
    }

    pub(super) fn revalidate(&self, cache: &Path) -> Result<(), ApplicationError> {
        let current = Self::open(self.folder.clone(), cache)?;
        if current.node.id != self.node.id || current.node.path != self.node.path {
            return Err(changed_directory());
        }
        Ok(())
    }

    fn sync(&self, root: &Path) -> Result<(), ApplicationError> {
        self.node.file.sync_all().map_err(io)?;
        let root = Node::anchor(root)?;
        if !self.node.path.starts_with(&root.path) {
            return Err(changed_directory());
        }
        for parent in self.node.path.ancestors().skip(1) {
            let directory = Node::anchor(parent)?;
            directory.file.sync_all().map_err(io)?;
            if directory.id == root.id {
                return Ok(());
            }
        }
        Err(changed_directory())
    }

    pub(super) fn read(&self, name: &str, limit: u64) -> Result<Vec<u8>, ApplicationError> {
        match walk::lookup(&self.node, name)? {
            walk::Entry::Node(file) if file.id.dev == self.node.id.dev => file.read(limit),
            _ => Err(changed_directory()),
        }
    }
}

fn changed_directory() -> ApplicationError {
    ApplicationError::PreImageMismatch("Durable backup directory identity changed".into())
}

fn check_ancestry(node: &Node, excluded: &Node) -> Result<(), ApplicationError> {
    for path in node.path.ancestors() {
        if Node::anchor(path)?.id == excluded.id {
            return Err(ApplicationError::InvalidArgs(
                "Durable backup and cache directories overlap".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn publish(dir: &Node, name: &str, bytes: &[u8]) -> Result<(), ApplicationError> {
    use rustix::fs::{AtFlags, Mode, OFlags, linkat, openat, unlinkat};
    use std::io::Write;

    let fd = &dir.file;
    let temp = format!(".{name}.tmp");
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file =
        fs::File::from(openat(fd, temp.as_str(), flags, Mode::RUSR | Mode::WUSR).map_err(io)?);
    let result = (|| {
        file.write_all(bytes).map_err(io)?;
        file.sync_all().map_err(io)?;
        linkat(fd, temp.as_str(), fd, name, AtFlags::empty()).map_err(io)
    })();
    let cleanup = unlinkat(fd, temp.as_str(), AtFlags::empty()).map_err(io);
    match (result, cleanup) {
        (Err(primary), Err(cleanup)) => Err(io(format!("{primary}, cleanup failed: {cleanup}"))),
        (published, removed) => published.and(removed),
    }
}

#[cfg(not(unix))]
fn publish(_: &Node, _: &str, _: &[u8]) -> Result<(), ApplicationError> {
    Err(io("Directory-relative backup publication unavailable"))
}

pub(super) fn create(
    root: &Path,
    cache_dir: &Path,
    path: &Path,
    req: &BackupCreateRequest,
    now: u64,
) -> Result<String, ApplicationError> {
    let folder = folder(root, &req.backup_dir_label, &req.target)?;
    let verified = Destination::prepare(folder, cache_dir)?;
    verified.node.file.lock().map_err(io)?;
    let nonce = RandomState::new().hash_one(now);
    let backup_id = format!(
        "{now}-{}-{nonce:x}{}",
        &req.pre_image_sha256[..12],
        verified.identity_suffix()
    );
    publish(
        &verified.node,
        &format!("{backup_id}.bak"),
        req.original_content.as_bytes(),
    )?;
    let manifest = Manifest {
        backup_id: backup_id.clone(),
        scope_root_id: req.target.scope_root_id.clone(),
        skill_id: req.target.skill_id.clone(),
        canonical_path: path.to_owned(),
        pre_image_sha256: req.pre_image_sha256.clone(),
        post_image_sha256: req.post_image_sha256.clone(),
        created_at_ms: now,
    };
    verified.revalidate(cache_dir)?;
    publish(
        &verified.node,
        &format!("{backup_id}.meta.json"),
        &serde_json::to_vec(&manifest).map_err(io)?,
    )?;
    verified.sync(root)?;
    verified.revalidate(cache_dir)?;
    Ok(backup_id)
}

pub(super) fn verify(
    root: &Path,
    cache_dir: &Path,
    path: &Path,
    req: &GuardedReplaceRequest,
    post_hash: &str,
) -> Result<Destination, ApplicationError> {
    verify_plan(req)?;
    let folder = folder(root, "repair", &req.target)?;
    let verified = Destination::open(folder, cache_dir)?;
    verified.node.file.lock_shared().map_err(io)?;
    let manifest = verified.manifest(&req.backup_id)?;
    let original = verified.read(&format!("{}.bak", req.backup_id), SKILL_LIMIT)?;
    verify_image(path, req, post_hash, &manifest, &original)?;
    verified.revalidate(cache_dir)?;
    Ok(verified)
}

fn verify_plan(req: &GuardedReplaceRequest) -> Result<(), ApplicationError> {
    if req.plan_id.is_empty() || component(&req.backup_id)? != req.backup_id {
        return Err(ApplicationError::InvalidArgs(
            "Missing repair plan or invalid backup ID".into(),
        ));
    }
    Ok(())
}

fn verify_image(
    path: &Path,
    req: &GuardedReplaceRequest,
    post_hash: &str,
    manifest: &Manifest,
    original: &[u8],
) -> Result<(), ApplicationError> {
    let pre = &req.expected_pre.image;
    let valid = (
        &manifest.backup_id,
        &manifest.scope_root_id,
        &manifest.skill_id,
        manifest.canonical_path.as_path(),
    ) == (
        &req.backup_id,
        &req.target.scope_root_id,
        &req.target.skill_id,
        path,
    ) && manifest.post_image_sha256 == post_hash
        && sha256_hex(original) == manifest.pre_image_sha256
        && matches!(pre, FileImage::Present { sha256, .. } if *sha256 == manifest.pre_image_sha256);
    if !valid {
        return Err(ApplicationError::PreImageMismatch(
            "Durable backup differs from the approved repair".into(),
        ));
    }
    Ok(())
}
