//! Contained pull-mode skill and resource loading sharing `SessionRegistry`.

use skill_issue_domain::safety::{WalkOutcome, walk_observations};
use skill_issue_domain::session::{
    DeliveryChannel, PendingSlot, SessionRef, SkillKey, TerminalPayload, TerminalReport,
    TransitionOutcome,
};

use crate::ApplicationError;
use crate::ports::{
    ClockPort, IndexedSkillRecord, LibraryFsPort, ReadFileResult, ScopedSkillRoot, StateStorePort,
};

/// Injected ports required by `load_skill` and `read_skill_resource`.
pub struct LoadDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Trusted filesystem port with handle-bound containment observations.
    pub fs: &'a dyn LibraryFsPort,
    /// Clock source.
    pub clock: &'a dyn ClockPort,
}

/// Request to load canonical `SKILL.md` for a skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadSkillRequest {
    /// Skill identifier to load.
    pub skill_id: String,
    /// Canonical project root for scoping.
    pub project_root: String,
    /// Trusted root handle descriptor containing this skill.
    pub root: ScopedSkillRoot,
    /// Channel (`DeliveryChannel::Mcp` or `DeliveryChannel::Cli`).
    pub channel: DeliveryChannel,
    /// Optional expected catalog fingerprint for pinning.
    pub expected_fingerprint: Option<String>,
    /// Optional verified bound session reference.
    pub session: Option<SessionRef>,
    /// Unique invocation ID used for bound delivery correlation.
    pub invocation_id: u64,
    /// Authenticated confirmation flag from a verified host receipt bridge.
    pub confirmed_model_visible: bool,
    /// Inclusive delivery deadline in milliseconds.
    pub deadline_ms: i64,
}

/// Output returned by `load_skill`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadSkillOutput {
    /// Winning catalog scope root ID.
    pub scope_root_id: String,
    /// Stable skill ID.
    pub skill_id: String,
    /// Verbatim UTF-8 `SKILL.md` content.
    pub content: String,
    /// SHA-256 digest of staged canonical bytes.
    pub file_sha256: String,
    /// Catalog content fingerprint.
    pub content_fingerprint: String,
    /// Total UTF-8 byte length.
    pub total_bytes: u64,
    /// Confirmed delivery flag (true ONLY with authenticated receipt).
    pub delivered: bool,
    /// Bound delivery state label (`"load_requested"` or `"delivered"`), omitted if unbound.
    pub delivery_state: Option<&'static str>,
}

/// Request to read a contained relative resource file inside a single skill directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResourceRequest {
    /// Owning skill identifier.
    pub skill_id: String,
    /// Canonical project root.
    pub project_root: String,
    /// Root handle containing the skill directory.
    pub root: ScopedSkillRoot,
    /// Relative path inside the skill directory.
    pub rel_path: String,
    /// Optional expected fingerprint pin.
    pub expected_fingerprint: Option<String>,
}

/// Output returned by `read_skill_resource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResourceOutput {
    /// Skill identifier.
    pub skill_id: String,
    /// Contained relative path that was read.
    pub rel_path: String,
    /// File contents.
    pub content: String,
    /// File SHA-256 digest.
    pub sha256: String,
    /// Total byte length.
    pub total_bytes: u64,
}

fn map_walk_outcome(outcome: WalkOutcome, target: &str) -> Result<(), ApplicationError> {
    match outcome {
        WalkOutcome::Ok { .. } => Ok(()),
        WalkOutcome::SymlinkLoop => Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_LOOP",
            detail: format!("symlink loop while resolving {target}"),
        }),
        WalkOutcome::EscapeDenied => Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            detail: format!("path escapes trusted root: {target}"),
        }),
        WalkOutcome::DepthExceeded => Err(ApplicationError::ContainmentDenied {
            code: "DEPTH_EXCEEDED",
            detail: format!("path walk depth exceeded for {target}"),
        }),
        WalkOutcome::PermissionDenied => Err(ApplicationError::ContainmentDenied {
            code: "PERMISSION_DENIED",
            detail: format!("permission denied for {target}"),
        }),
        WalkOutcome::BrokenTarget => Err(ApplicationError::ResourceNotFound(target.to_string())),
        WalkOutcome::InvalidFileType => Err(ApplicationError::ContainmentDenied {
            code: "INVALID_FILE_TYPE",
            detail: format!("invalid file type at {target}"),
        }),
        WalkOutcome::IoError => Err(ApplicationError::IoError(format!(
            "failed to walk {target}"
        ))),
    }
}

fn resolve_and_read_pinned(
    deps: &LoadDeps<'_>,
    project_root: &str,
    skill_id: &str,
    expected_fp: Option<&str>,
    root: &ScopedSkillRoot,
    override_rel: Option<&str>,
) -> Result<(IndexedSkillRecord, ReadFileResult), ApplicationError> {
    let record = deps
        .store
        .load_skill_record(project_root, skill_id)?
        .ok_or_else(|| ApplicationError::SkillNotFound(skill_id.to_string()))?;
    if let Some(expected) = expected_fp
        && expected != record.key.version_hash
    {
        return Err(ApplicationError::FingerprintMismatch(skill_id.to_string()));
    }
    let rel = override_rel.unwrap_or(&record.rel_path);
    let read = deps.fs.read_contained_file(root, rel)?;
    map_walk_outcome(
        walk_observations(read.root_obj_id, &read.root_name, rel, &read.observations),
        rel,
    )?;
    Ok((record, read))
}

fn record_bound_load(
    deps: &LoadDeps<'_>,
    req: &LoadSkillRequest,
    sref: &SessionRef,
    key: &SkillKey,
    read: &ReadFileResult,
) -> Result<(bool, Option<&'static str>), ApplicationError> {
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    let mut registry = deps.store.load_registry()?;
    let requested = registry.request_load(
        sref,
        key,
        PendingSlot {
            invocation_id: req.invocation_id,
            channel: req.channel,
            version_hash: key.version_hash.clone(),
            generation: sref.generation,
            expected_bytes: read.total_bytes,
            expected_digest: read.sha256.clone(),
            deadline_ms: req.deadline_ms,
            whole_file: true,
            tool_id: None,
        },
        now_i64,
    );
    if requested != TransitionOutcome::Applied {
        return Ok((false, Some("load_requested")));
    }
    let mut delivered = false;
    if req.confirmed_model_visible {
        let confirm_ts = now_i64.saturating_add(1);
        let applied = registry.apply_load_terminal(
            TerminalReport {
                target: sref,
                key,
                invocation_id: req.invocation_id,
                channel: req.channel,
                payload: TerminalPayload::FullSuccess {
                    digest: read.sha256.clone(),
                    bytes: read.total_bytes,
                    receipt_ts_ms: confirm_ts,
                    whole_untransformed: true,
                },
                native_witness: None,
            },
            confirm_ts,
        );
        delivered = applied == TransitionOutcome::Applied;
    }
    deps.store.save_registry(&registry)?;
    let state = if delivered {
        "delivered"
    } else {
        "load_requested"
    };
    Ok((delivered, Some(state)))
}

/// Loads `SKILL.md` through containment verification and records bound delivery in `SessionRegistry`.
pub fn load_skill(
    deps: &LoadDeps<'_>,
    req: &LoadSkillRequest,
) -> Result<LoadSkillOutput, ApplicationError> {
    let (record, read) = resolve_and_read_pinned(
        deps,
        &req.project_root,
        &req.skill_id,
        req.expected_fingerprint.as_deref(),
        &req.root,
        None,
    )?;
    if read.sha256 != record.digest {
        return Err(ApplicationError::FingerprintMismatch(req.skill_id.clone()));
    }
    let (delivered, delivery_state) = match req.session.as_ref() {
        None => (false, None),
        Some(sref) => record_bound_load(deps, req, sref, &record.key, &read)?,
    };
    Ok(LoadSkillOutput {
        scope_root_id: record.key.scope_root_id,
        skill_id: record.key.skill_id,
        content: read.content,
        file_sha256: read.sha256,
        content_fingerprint: record.key.version_hash,
        total_bytes: read.total_bytes,
        delivered,
        delivery_state,
    })
}

/// Reads a single contained resource file inside a skill directory (never mutates delivery).
pub fn read_skill_resource(
    deps: &LoadDeps<'_>,
    req: &ReadResourceRequest,
) -> Result<ReadResourceOutput, ApplicationError> {
    let (record, read) = resolve_and_read_pinned(
        deps,
        &req.project_root,
        &req.skill_id,
        req.expected_fingerprint.as_deref(),
        &req.root,
        Some(&req.rel_path),
    )?;
    Ok(ReadResourceOutput {
        skill_id: record.key.skill_id,
        rel_path: req.rel_path.clone(),
        content: read.content,
        sha256: read.sha256,
        total_bytes: read.total_bytes,
    })
}
