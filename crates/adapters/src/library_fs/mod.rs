//! Trusted filesystem adapter.

mod repair;
mod scan;
mod walk;

#[cfg(test)]
mod tests;

pub use repair::{RollbackRepair, prune_backups};

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use skill_issue_application::{
    ApplicationError,
    library::resolve_repair_skill,
    ports::{
        ArtifactStat, BackupCreateRequest, GuardedReplaceRequest, LibraryFsPort, RawSkillFile,
        ReadFileResult, ScopedSkillRoot, SkillIssueRecord, SkillResourceReadRequest,
    },
};
use skill_issue_domain::safety::{
    GuardedTargetSnapshot, PatchOutcome, ReplacementCapability, WalkOutcome,
};

use crate::digest::sha256_hex;
use walk::{Node, Walked};

const SKILL_LIMIT: u64 = 4 * 1024 * 1024;
const RESOURCE_LIMIT: u64 = 16 * 1024 * 1024;

/// Uses only roots registered by the composition root as trusted.
pub struct ContainedLibraryFs {
    roots: BTreeMap<String, (ScopedSkillRoot, Node)>,
    backups_dir: PathBuf,
    cache_dir: Option<PathBuf>,
}

impl ContainedLibraryFs {
    pub fn new(
        roots: impl IntoIterator<Item = ScopedSkillRoot>,
        backups_dir: impl Into<PathBuf>,
    ) -> Result<Self, ApplicationError> {
        let mut trusted = BTreeMap::new();
        for root in roots {
            let handle = Node::anchor(Path::new(&root.root_path))?;
            if trusted
                .insert(root.scope_root_id.clone(), (root, handle))
                .is_some()
            {
                return Err(ApplicationError::InvalidArgs(
                    "Duplicate trusted root ID".into(),
                ));
            }
        }
        Ok(Self {
            roots: trusted,
            backups_dir: backups_dir.into(),
            cache_dir: None,
        })
    }

    /// Binds the disposable cache directory so bootstrap and every repair refuse overlap (`M13`).
    pub fn with_cache_dir(
        mut self,
        cache_dir: impl Into<PathBuf>,
    ) -> Result<Self, ApplicationError> {
        let cache_dir = cache_dir.into();
        crate::config::ensure_disjoint_from_cache(&self.backups_dir, &cache_dir, "backups_dir")?;
        self.cache_dir = Some(cache_dir);
        Ok(self)
    }

    fn verify_backup_root(&self) -> Result<&Path, ApplicationError> {
        let Some(cache_dir) = self.cache_dir.as_deref() else {
            return Err(ApplicationError::InvalidArgs(
                "Repair writes require an explicitly configured disposable cache directory".into(),
            ));
        };
        crate::config::ensure_disjoint_from_cache(&self.backups_dir, cache_dir, "backups_dir")?;
        Ok(cache_dir)
    }

    fn registered(&self, root: &ScopedSkillRoot) -> Result<Node, ApplicationError> {
        let (descriptor, _) = self.root(&root.scope_root_id)?;
        if descriptor != root {
            return Err(denied(WalkOutcome::EscapeDenied));
        }
        self.root_node(&root.scope_root_id)
    }

    fn root(&self, id: &str) -> Result<&(ScopedSkillRoot, Node), ApplicationError> {
        self.roots
            .get(id)
            .ok_or_else(|| ApplicationError::InvalidArgs("Unregistered skill root".into()))
    }

    fn root_node(&self, id: &str) -> Result<Node, ApplicationError> {
        let (descriptor, saved) = self.root(id)?;
        let live = Node::anchor(Path::new(&descriptor.root_path))?;
        if live.id != saved.id {
            return Err(denied(WalkOutcome::EscapeDenied));
        }
        Ok(live)
    }

    /// Restores a verified repair backup using the same contained replacement as repair.
    pub fn rollback_repair(
        &self,
        target: &skill_issue_application::ports::SkillFileTarget,
        backup_id: Option<&str>,
        confirm: bool,
    ) -> Result<Option<RollbackRepair>, ApplicationError> {
        let (root, _) = self.root(&target.scope_root_id)?;
        let Some(resolved) = resolve_repair_skill(self, root, &target.skill_id)? else {
            return Ok(None);
        };
        let target = skill_issue_application::ports::SkillFileTarget {
            target_rel_path: resolved.rel_path,
            ..target.clone()
        };
        repair::rollback(
            self.root_node(&target.scope_root_id)?,
            (&self.backups_dir, self.verify_backup_root()?),
            &target,
            backup_id,
            confirm,
        )
    }
}

impl LibraryFsPort for ContainedLibraryFs {
    fn scan_root(&self, root: &ScopedSkillRoot) -> Result<Vec<RawSkillFile>, ApplicationError> {
        Ok(self.scan_root_with_issues(root)?.0)
    }

    fn scan_root_with_issues(
        &self,
        root: &ScopedSkillRoot,
    ) -> Result<(Vec<RawSkillFile>, Vec<SkillIssueRecord>), ApplicationError> {
        scan::skills_and_issues(self.registered(root)?, &root.scope_root_id)
    }

    fn path_exists_in_root(
        &self,
        root: &ScopedSkillRoot,
        rel_path: &str,
    ) -> Result<bool, ApplicationError> {
        let anchor = self.registered(root)?;
        let anchor_id = anchor.id;
        match walk::resolve(anchor, rel_path) {
            Ok(resolved) => {
                Ok(resolved.node.id != anchor_id
                    && (!rel_path.ends_with('/') || resolved.node.is_dir))
            }
            Err(ApplicationError::ContainmentDenied { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn read_contained_file(
        &self,
        root: &ScopedSkillRoot,
        rel_path: &str,
    ) -> Result<ReadFileResult, ApplicationError> {
        read(self.registered(root)?, rel_path, file_limit(rel_path))
    }

    fn read_skill_resource_file(
        &self,
        req: &SkillResourceReadRequest,
    ) -> Result<ReadFileResult, ApplicationError> {
        let root = self.registered(&req.root)?;
        let directory = if req.skill_dir_rel_path.is_empty() {
            "."
        } else {
            &req.skill_dir_rel_path
        };
        let dir = walk::resolve(root, directory)?.node;
        if !dir.is_dir || dir.id != req.skill_dir_id {
            return Err(denied(WalkOutcome::EscapeDenied));
        }
        read(dir, &req.resource_rel_path, RESOURCE_LIMIT)
    }

    fn canonical_repair_path(
        &self,
        root: &ScopedSkillRoot,
        rel_path: &str,
    ) -> Result<String, ApplicationError> {
        repair::canonical_path(self.registered(root)?, rel_path)
    }

    fn probe_target(
        &self,
        scope_root_id: &str,
        _skill_id: &str,
        rel_path: &str,
    ) -> Result<(GuardedTargetSnapshot, ReplacementCapability), ApplicationError> {
        repair::probe(self.root_node(scope_root_id)?, rel_path)
    }

    fn sha256_hex(&self, bytes: &[u8]) -> String {
        sha256_hex(bytes)
    }

    fn create_durable_backup(&self, req: &BackupCreateRequest) -> Result<String, ApplicationError> {
        let cache_dir = self.verify_backup_root()?;
        repair::backup(
            self.root_node(&req.target.scope_root_id)?,
            &self.backups_dir,
            cache_dir,
            req,
        )
    }

    fn apply_guarded_replacement(
        &self,
        req: &GuardedReplaceRequest,
    ) -> Result<PatchOutcome, ApplicationError> {
        let cache_dir = self.verify_backup_root()?;
        repair::replace(
            self.root_node(&req.target.scope_root_id)?,
            &self.backups_dir,
            cache_dir,
            req,
        )
    }

    fn resolve_workspace_operand(
        &self,
        workspace_root: &str,
        literal_operand: &str,
    ) -> Result<Option<String>, ApplicationError> {
        let root = Node::anchor(Path::new(workspace_root))?;
        Ok(resolve_operand(root, literal_operand)?.map(|file| file.components.join("/")))
    }

    fn stat_skill_artifact(
        &self,
        scope_root_id: &str,
        canonical_path: &str,
    ) -> Result<Option<ArtifactStat>, ApplicationError> {
        let root = self.root_node(scope_root_id)?;
        let Some(found) = resolve_operand(root, canonical_path)? else {
            return Ok(None);
        };
        if found.node.is_dir {
            return Ok(None);
        }
        let limit = file_limit(&found.components.join("/"));
        let path = found.node.path.to_string_lossy().into_owned();
        let read = stage(found, limit)?;
        Ok(Some(ArtifactStat {
            digest: format!("sha256:{}", read.sha256),
            file_handle: read.file_obj_id.ino,
            utf8_bytes: read.total_bytes,
            canonical_path: path,
        }))
    }
}

fn resolve_operand(root: Node, operand: &str) -> Result<Option<Walked>, ApplicationError> {
    let Some(rel) = relative_operand(&root.path, operand) else {
        return Ok(None);
    };
    match walk::resolve(root, &rel) {
        Ok(found) => Ok(Some(found)),
        Err(ApplicationError::ContainmentDenied { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn relative_operand(anchor: &Path, operand: &str) -> Option<String> {
    let path = Path::new(operand);
    if !path.is_absolute() {
        return Some(operand.to_owned());
    }
    let prefix = if path.starts_with(anchor) {
        anchor
    } else {
        path.ancestors()
            .skip(1)
            .find(|prefix| canonical_anchor(prefix, anchor))?
    };
    let Ok(relative) = path.strip_prefix(prefix) else {
        return None;
    };
    relative
        .to_str()
        .map(|value| value.replace(std::path::MAIN_SEPARATOR, "/"))
}

fn canonical_anchor(prefix: &Path, anchor: &Path) -> bool {
    dunce::canonicalize(prefix).is_ok_and(|resolved| resolved == anchor)
}

fn file_limit(rel: &str) -> u64 {
    if rel.rsplit('/').next() == Some("SKILL.md") {
        SKILL_LIMIT
    } else {
        RESOURCE_LIMIT
    }
}

fn read(root: Node, rel: &str, limit: u64) -> Result<ReadFileResult, ApplicationError> {
    stage(walk::resolve(root, rel)?, limit)
}

fn stage(walked: Walked, limit: u64) -> Result<ReadFileResult, ApplicationError> {
    let bytes = walked.node.read(limit)?;
    let sha256 = sha256_hex(&bytes);
    let total_bytes = bytes.len() as u64;
    let content = String::from_utf8(bytes).map_err(|_| denied(WalkOutcome::InvalidFileType))?;
    Ok(ReadFileResult {
        content,
        sha256,
        total_bytes,
        root_obj_id: walked.root_id,
        root_name: walked.root_name,
        file_obj_id: walked.node.id,
        observations: walked.observations,
    })
}

fn denied(outcome: WalkOutcome) -> ApplicationError {
    let code = match outcome {
        WalkOutcome::SymlinkLoop => "SYMLINK_LOOP",
        WalkOutcome::BrokenTarget => "BROKEN_SYMLINK",
        WalkOutcome::DepthExceeded => "DEPTH_EXCEEDED",
        WalkOutcome::EscapeDenied => "SYMLINK_ESCAPE",
        WalkOutcome::PermissionDenied => "PERMISSION_DENIED",
        WalkOutcome::InvalidFileType => "INVALID_FILE_TYPE",
        WalkOutcome::Ok { .. } | WalkOutcome::IoError => "IO_ERROR",
    };
    ApplicationError::ContainmentDenied {
        code,
        detail: format!("{outcome:?}"),
    }
}

fn contain_io(error: io::Error) -> ApplicationError {
    match error.kind() {
        io::ErrorKind::NotFound => denied(WalkOutcome::BrokenTarget),
        io::ErrorKind::PermissionDenied => denied(WalkOutcome::PermissionDenied),
        _ => ApplicationError::ContainmentDenied {
            code: "IO_ERROR",
            detail: error.to_string(),
        },
    }
}
