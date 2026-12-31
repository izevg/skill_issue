//! Opt-in backup-first surgical `SKILL.md` repair with immutable plan ID and exact image hashes.

use skill_issue_domain::safety::{
    FileImage, GuardedTargetSnapshot, KeywordEdit, PatchOutcome, PatchPlan, SkillIssueCode,
    SkillIssueSeverity, WalkOutcome, frontmatter_text, parse_and_validate_skill_md,
    plan_frontmatter_repair, verify_guarded_replace, walk_observations,
};

use crate::ApplicationError;

#[cfg(test)]
mod tests;
use crate::ports::{
    BackupCreateRequest, GuardedReplaceRequest, LibraryFsPort, RawSkillFile, ReadFileResult,
    RepairPlanId, ScopedSkillRoot, SkillFileTarget,
};

/// Injected ports required for skill repair planning and opt-in apply.
pub struct RepairDeps<'a> {
    /// Library filesystem port with separate backup and guarded replace steps.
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
    /// Immutable operator-approved plan ID (MANDATORY on `RepairMode::Apply`).
    pub plan_id: Option<RepairPlanId>,
    /// Operator-confirmed pre-image SHA-256 hash (MANDATORY on `RepairMode::Apply`).
    pub expected_sha256: Option<String>,
    /// Dry-run vs opt-in `--apply`.
    pub mode: RepairMode,
    /// Optional explicit operator-supplied frontmatter `keywords` edit.
    pub keyword_edit: Option<KeywordEdit>,
}

/// Outcome returned by `repair_skill`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairOutcome {
    /// No surgical repair needed for this file.
    NoRepairNeeded,
    /// Dry-run proposal generated without writing any file.
    Planned {
        /// Deterministic plan identifier bound to the target and exact image hashes.
        plan_id: RepairPlanId,
        /// Pre-image SHA-256 digest.
        pre_image_sha256: String,
        /// Computed SHA-256 digest of the proposed post-image bytes.
        post_image_sha256: String,
        /// Proposed surgical replacement bytes.
        proposed_content: String,
    },
    /// Durable backup persisted outside cache and guarded replacement verified.
    Applied {
        /// Immutable plan ID executed.
        plan_id: RepairPlanId,
        /// Durable backup ID created before modification.
        backup_id: String,
        /// Pre-image SHA-256 digest.
        pre_image_sha256: String,
        /// Verified post-image SHA-256 digest of the proposed bytes.
        post_image_sha256: String,
    },
}

/// Operator-visible preview of a scoped repair and its exact content hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRepairPlan {
    pub plan_id: RepairPlanId,
    pub target: SkillFileTarget,
    pub canonical_target_path: String,
    pub frontmatter_diff: String,
    pub pre_image_sha256: String,
    pub post_image_sha256: String,
    pub proposed_content: String,
}

/// Finds the deterministic candidate for a canonical skill ID in one trusted scope.
pub fn resolve_repair_skill(
    fs: &dyn LibraryFsPort,
    root: &ScopedSkillRoot,
    skill_id: &str,
) -> Result<Option<RawSkillFile>, ApplicationError> {
    let candidate = fs
        .scan_root(root)?
        .into_iter()
        .filter(|raw| raw.root_id == root.scope_root_id)
        .filter_map(|raw| {
            let report = parse_and_validate_skill_md(&raw.content, &raw.dir_slug);
            let has_error = report
                .diagnostics
                .iter()
                .any(|diag| diag.severity == SkillIssueSeverity::Error);
            (report.resolved_id == skill_id).then_some((has_error, raw))
        })
        .min_by(|(left_error, left), (right_error, right)| {
            (left_error, &left.rel_path).cmp(&(right_error, &right.rel_path))
        });
    Ok(candidate.map(|(_, raw)| raw))
}

/// Plans a repair selected solely by its canonical scoped ID.
pub fn plan_skill_repair(
    deps: &RepairDeps<'_>,
    root: &ScopedSkillRoot,
    skill_id: &str,
) -> Result<Option<SkillRepairPlan>, ApplicationError> {
    plan_skill_repair_with_keywords(deps, root, skill_id, None)
}

/// Plans a repair selected by canonical scoped ID with optional operator `keywords` edits.
pub fn plan_skill_repair_with_keywords(
    deps: &RepairDeps<'_>,
    root: &ScopedSkillRoot,
    skill_id: &str,
    keyword_edit: Option<KeywordEdit>,
) -> Result<Option<SkillRepairPlan>, ApplicationError> {
    let raw = resolve_repair_skill(deps.fs, root, skill_id)?
        .ok_or_else(|| ApplicationError::SkillNotFound(skill_id.into()))?;
    let req = RepairRequest {
        root: root.clone(),
        skill_id: skill_id.into(),
        rel_path: raw.rel_path,
        dir_slug: raw.dir_slug,
        plan_id: None,
        expected_sha256: None,
        mode: RepairMode::DryRun,
        keyword_edit,
    };
    let Some(prepared) = prepare(deps, &req)? else {
        return Ok(None);
    };
    let frontmatter_diff =
        frontmatter_diff(&req.rel_path, &prepared.read.content, &prepared.proposed);
    Ok(Some(SkillRepairPlan {
        plan_id: prepared.plan_id,
        target: file_target(&req),
        canonical_target_path: prepared.canonical_target_path,
        frontmatter_diff,
        pre_image_sha256: prepared.read.sha256,
        post_image_sha256: prepared.post_sha256,
        proposed_content: prepared.proposed,
    }))
}

fn frontmatter_diff(path: &str, before: &str, after: &str) -> String {
    let old = frontmatter_text(before).unwrap_or_default();
    let new = frontmatter_text(after).unwrap_or_default();
    let old_count = old.lines().count();
    let old_start = usize::from(old_count != 0);
    let new_count = new.lines().count();
    let mut patch =
        format!("--- a/{path}\n+++ b/{path}\n@@ -{old_start},{old_count} +1,{new_count} @@\n");
    diff_lines(&mut patch, '-', old);
    diff_lines(&mut patch, '+', new);
    patch
}

fn diff_lines(patch: &mut String, prefix: char, text: &str) {
    for line in text.split_inclusive('\n') {
        patch.push(prefix);
        patch.push_str(line);
        if !line.ends_with('\n') {
            patch.push_str("\n\\ No newline at end of file\n");
        }
    }
}

fn file_target(req: &RepairRequest) -> SkillFileTarget {
    SkillFileTarget {
        scope_root_id: req.root.scope_root_id.clone(),
        skill_id: req.skill_id.clone(),
        target_rel_path: req.rel_path.clone(),
    }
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
    if !matches!(walk, WalkOutcome::Ok { identity }
        if identity.root_id == read.root_obj_id && identity.file_handle == read.file_obj_id)
    {
        return Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            detail: format!("repair target rejected by containment walk: {rel_path}"),
        });
    }
    if fs.sha256_hex(read.content.as_bytes()) != read.sha256
        || read.total_bytes != read.content.len() as u64
    {
        return Err(ApplicationError::PreImageMismatch(rel_path.to_string()));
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

fn check_apply_pre_image(
    req: &RepairRequest,
    read: &ReadFileResult,
    pre_snap: &GuardedTargetSnapshot,
) -> Result<(), ApplicationError> {
    req.plan_id
        .as_ref()
        .filter(|id| !id.as_str().trim().is_empty())
        .ok_or_else(|| {
            ApplicationError::InvalidArgs("plan_id is required for repair --apply".into())
        })?;
    let expected_sha = req
        .expected_sha256
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            ApplicationError::PreImageMismatch(
                "expected_sha256 is required for repair --apply".into(),
            )
        })?;
    if expected_sha != read.sha256 {
        return Err(ApplicationError::PreImageMismatch(req.rel_path.clone()));
    }
    let matches_live = match &pre_snap.image {
        FileImage::Present { identity, sha256 } => {
            *identity == read.file_obj_id && *sha256 == read.sha256
        }
        FileImage::Absent => false,
    };
    if !matches_live {
        return Err(ApplicationError::PreImageMismatch(
            "staged read no longer matches live target identity or digest".into(),
        ));
    }
    Ok(())
}

fn compute_plan_id(
    fs: &dyn LibraryFsPort,
    req: &RepairRequest,
    read: &ReadFileResult,
    canonical_path: &str,
    post_sha256: &str,
) -> RepairPlanId {
    let identity = read.file_obj_id;
    let fields = [
        req.root.scope_root_id.as_str(),
        req.skill_id.as_str(),
        canonical_path,
        req.rel_path.as_str(),
        read.sha256.as_str(),
        post_sha256,
    ];
    let mut input = format!("skill-repair-v2:{}:{}:", identity.dev, identity.ino);
    for field in fields {
        input.push_str(&format!("{}:{field}", field.len()));
    }
    fs.sha256_hex(input.as_bytes()).into()
}

fn check_proposed_document(proposed: &str, dir_slug: &str) -> Result<(), ApplicationError> {
    let post_report = parse_and_validate_skill_md(proposed, dir_slug);
    let post_parse_failed = post_report.diagnostics.iter().any(|d| {
        d.code == SkillIssueCode::InvalidFrontmatter || d.code == SkillIssueCode::DuplicateKey
    });
    (!post_parse_failed).then_some(()).ok_or_else(|| {
        ApplicationError::PostImageMismatch("proposed repair failed post-image validation".into())
    })
}

fn apply_verified_repair(
    deps: &RepairDeps<'_>,
    req: &RepairRequest,
    prepared: PreparedRepair,
) -> Result<RepairOutcome, ApplicationError> {
    let PreparedRepair {
        read,
        proposed,
        post_sha256,
        plan_id,
        ..
    } = prepared;
    check_proposed_document(&proposed, &req.dir_slug)?;
    let (pre_snap, capability) =
        deps.fs
            .probe_target(&req.root.scope_root_id, &req.skill_id, &req.rel_path)?;
    check_apply_pre_image(req, &read, &pre_snap)?;
    if req.plan_id.as_ref() != Some(&plan_id) {
        return Err(ApplicationError::InvalidArgs(
            "repair plan does not match the live target and proposed image".into(),
        ));
    }
    let expected_post = GuardedTargetSnapshot {
        parent_dir_identity: pre_snap.parent_dir_identity,
        image: match &pre_snap.image {
            FileImage::Present { identity, .. } => FileImage::Present {
                identity: *identity,
                sha256: post_sha256.clone(),
            },
            FileImage::Absent => FileImage::Absent,
        },
    };
    let plan = PatchPlan {
        expected_parent_dir: pre_snap.parent_dir_identity,
        expected_pre: pre_snap.image.clone(),
        expected_post: expected_post.image.clone(),
        parse_ok: true,
    };
    map_patch_outcome(
        verify_guarded_replace(&plan, capability, &pre_snap, &pre_snap, &expected_post),
        &req.rel_path,
    )?;
    let target = file_target(req);
    let backup_id = deps.fs.create_durable_backup(&BackupCreateRequest {
        target: target.clone(),
        original_content: read.content,
        pre_image_sha256: read.sha256.clone(),
        post_image_sha256: post_sha256.clone(),
        backup_dir_label: "repair".into(),
    })?;
    let outcome = deps.fs.apply_guarded_replacement(&GuardedReplaceRequest {
        plan_id: plan_id.clone(),
        backup_id: backup_id.clone(),
        target,
        expected_pre: pre_snap,
        expected_post,
        proposed_content: proposed,
    })?;
    map_patch_outcome(outcome, &req.rel_path)?;
    Ok(RepairOutcome::Applied {
        plan_id,
        backup_id,
        pre_image_sha256: read.sha256,
        post_image_sha256: post_sha256,
    })
}

struct PreparedRepair {
    read: ReadFileResult,
    proposed: String,
    post_sha256: String,
    canonical_target_path: String,
    plan_id: RepairPlanId,
}

fn prepare(
    deps: &RepairDeps<'_>,
    req: &RepairRequest,
) -> Result<Option<PreparedRepair>, ApplicationError> {
    let read = verify_walk(&req.root, &req.rel_path, deps.fs)?;
    let report = plan_frontmatter_repair(&read.content, &req.dir_slug, req.keyword_edit.as_ref());
    if report.manual_resolution_required {
        return Err(ApplicationError::InvalidArgs(
            "mixed line endings require manual resolution".into(),
        ));
    }
    if req.keyword_edit.is_some()
        && report
            .diagnostics
            .iter()
            .any(|d| d.message == "invalid operator keyword edit")
    {
        return Err(ApplicationError::InvalidArgs(
            "invalid operator frontmatter keywords".into(),
        ));
    }
    if report.resolved_id != req.skill_id {
        return Err(ApplicationError::PreImageMismatch(req.rel_path.clone()));
    }
    let Some(proposed) = report.proposed_repair else {
        return Ok(None);
    };
    let canonical_target_path = deps.fs.canonical_repair_path(&req.root, &req.rel_path)?;
    let post_sha256 = deps.fs.sha256_hex(proposed.as_bytes());
    let plan_id = compute_plan_id(deps.fs, req, &read, &canonical_target_path, &post_sha256);
    Ok(Some(PreparedRepair {
        post_sha256,
        canonical_target_path,
        plan_id,
        read,
        proposed,
    }))
}

/// Plans or applies a surgical frontmatter repair using separate backup and guarded replace steps.
pub fn repair_skill(
    deps: &RepairDeps<'_>,
    req: &RepairRequest,
) -> Result<RepairOutcome, ApplicationError> {
    let mut resolved = req.clone();
    if let Some(raw) = resolve_repair_skill(deps.fs, &req.root, &req.skill_id)? {
        resolved.rel_path = raw.rel_path;
        resolved.dir_slug = raw.dir_slug;
    }
    let req = &resolved;
    let Some(prepared) = prepare(deps, req)? else {
        return Ok(RepairOutcome::NoRepairNeeded);
    };
    if req.mode == RepairMode::DryRun {
        return Ok(RepairOutcome::Planned {
            plan_id: prepared.plan_id,
            pre_image_sha256: prepared.read.sha256,
            post_image_sha256: prepared.post_sha256,
            proposed_content: prepared.proposed,
        });
    }
    apply_verified_repair(deps, req, prepared)
}
