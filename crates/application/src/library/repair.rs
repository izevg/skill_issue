//! Opt-in backup-first surgical `SKILL.md` repair (dry-run by default).

use skill_issue_domain::safety::{
    FileImage, GuardedTargetSnapshot, PatchOutcome, PatchPlan, SkillIssueCode, WalkOutcome,
    parse_and_validate_skill_md, verify_guarded_replace, walk_observations,
};

use crate::ApplicationError;
use crate::ports::{LibraryFsPort, ReadFileResult, RepairApplyRequest, ScopedSkillRoot};

/// Injected ports required for skill repair planning and opt-in apply.
pub struct RepairDeps<'a> {
    /// Library filesystem port with guarded backup-first apply.
    pub fs: &'a dyn LibraryFsPort,
}

/// Execution mode for `repair_skill`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairMode {
    /// Dry-run plan only; never modifies files or writes backups.
    DryRun,
    /// Opt-in operator invocation saving durable backup before guarded write.
    Apply,
}

/// Request to plan or apply a surgical `SKILL.md` frontmatter repair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairRequest {
    /// Trusted root containing the target skill.
    pub root: ScopedSkillRoot,
    /// Target skill ID.
    pub skill_id: String,
    /// Relative path to `SKILL.md`.
    pub rel_path: String,
    /// Directory slug used for fallback `name` proposal.
    pub dir_slug: String,
    /// Optional expected pre-image SHA-256 required for `--apply`.
    pub expected_sha256: Option<String>,
    /// Dry-run vs opt-in `--apply`.
    pub mode: RepairMode,
}

/// Outcome returned by `repair_skill`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairOutcome {
    /// No surgical repair needed for this file.
    NoRepairNeeded,
    /// Dry-run proposal generated without writing any file.
    Planned {
        /// Pre-image SHA-256 digest.
        pre_image_sha256: String,
        /// Proposed surgical replacement bytes.
        proposed_content: String,
    },
    /// Backup persisted outside cache and guarded repair applied.
    Applied {
        /// Durable backup ID created before modification.
        backup_id: String,
        /// Pre-image SHA-256 digest.
        pre_image_sha256: String,
    },
}

fn verify_walk(
    root: &ScopedSkillRoot,
    rel_path: &str,
    fs: &dyn LibraryFsPort,
) -> Result<ReadFileResult, ApplicationError> {
    let read = fs.read_contained_file(root, rel_path)?;
    let walk = walk_observations(
        read.root_obj_id,
        &read.root_name,
        rel_path,
        &read.observations,
    );
    if !matches!(walk, WalkOutcome::Ok { .. }) {
        return Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            detail: format!("repair target rejected by containment walk: {rel_path}"),
        });
    }
    Ok(read)
}

fn map_patch_outcome(outcome: PatchOutcome, rel_path: &str) -> Result<(), ApplicationError> {
    match outcome {
        PatchOutcome::Applied => Ok(()),
        PatchOutcome::GuardedWriteRequired => {
            Err(ApplicationError::GuardedWriteRequired(rel_path.to_string()))
        }
        PatchOutcome::PreImageMismatch => {
            Err(ApplicationError::PreImageMismatch(rel_path.to_string()))
        }
        PatchOutcome::PostImageMismatch => {
            Err(ApplicationError::PostImageMismatch(rel_path.to_string()))
        }
        PatchOutcome::ParseFailed => Err(ApplicationError::InvalidArgs("parse failed".into())),
    }
}

fn apply_verified_repair(
    deps: &RepairDeps<'_>,
    req: &RepairRequest,
    read: ReadFileResult,
    proposed: String,
) -> Result<RepairOutcome, ApplicationError> {
    let post_report = parse_and_validate_skill_md(&proposed, &req.dir_slug);
    let post_parse_failed = post_report.diagnostics.iter().any(|d| {
        d.code == SkillIssueCode::InvalidFrontmatter || d.code == SkillIssueCode::DuplicateKey
    });
    if post_parse_failed {
        return Err(ApplicationError::PostImageMismatch(
            "proposed repair failed post-image validation".into(),
        ));
    }
    let (pre_snap, capability) =
        deps.fs
            .probe_target(&req.root.scope_root_id, &req.skill_id, &req.rel_path)?;
    if let Some(expected) = req.expected_sha256.as_deref()
        && expected != read.sha256
    {
        return Err(ApplicationError::PreImageMismatch(req.rel_path.clone()));
    }
    let plan = PatchPlan {
        expected_parent_dir: pre_snap.parent_dir_identity,
        expected_pre: pre_snap.image.clone(),
        expected_post: pre_snap.image.clone(),
        parse_ok: true,
    };
    map_patch_outcome(
        verify_guarded_replace(&plan, capability, &pre_snap, &pre_snap, &pre_snap),
        &req.rel_path,
    )?;
    let expected_post = GuardedTargetSnapshot {
        parent_dir_identity: pre_snap.parent_dir_identity,
        image: match &pre_snap.image {
            FileImage::Present { identity, .. } => FileImage::Present {
                identity: *identity,
                sha256: read.sha256.clone(),
            },
            FileImage::Absent => FileImage::Absent,
        },
    };
    let applied = deps.fs.apply_guarded_repair(&RepairApplyRequest {
        scope_root_id: req.root.scope_root_id.clone(),
        skill_id: req.skill_id.clone(),
        target_rel_path: req.rel_path.clone(),
        expected_pre: pre_snap,
        expected_post,
        proposed_content: proposed,
        backup_dir_label: "repair".into(),
    })?;
    map_patch_outcome(applied.outcome, &req.rel_path)?;
    Ok(RepairOutcome::Applied {
        backup_id: applied.backup_id,
        pre_image_sha256: read.sha256,
    })
}

/// Plans or applies a surgical frontmatter repair using backup-first guarded replacement.
pub fn repair_skill(
    deps: &RepairDeps<'_>,
    req: &RepairRequest,
) -> Result<RepairOutcome, ApplicationError> {
    let read = verify_walk(&req.root, &req.rel_path, deps.fs)?;
    let report = parse_and_validate_skill_md(&read.content, &req.dir_slug);
    if report.manual_resolution_required {
        return Err(ApplicationError::InvalidArgs(
            "mixed line endings require manual resolution".into(),
        ));
    }
    let Some(proposed) = report.proposed_repair else {
        return Ok(RepairOutcome::NoRepairNeeded);
    };
    if req.mode == RepairMode::DryRun {
        return Ok(RepairOutcome::Planned {
            pre_image_sha256: read.sha256,
            proposed_content: proposed,
        });
    }
    apply_verified_repair(deps, req, read, proposed)
}
