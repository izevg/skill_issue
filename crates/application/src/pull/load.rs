//! Two-phase contained skill loading and skill-directory-contained resource reading.

use skill_issue_domain::safety::{WalkOutcome, walk_observations};
use skill_issue_domain::session::{
    DeliveryChannel, PendingSlot, SessionRef, SkillKey, TerminalPayload, TransitionOutcome,
};

use crate::ApplicationError;
use crate::ports::{
    ClockPort, LibraryFsPort, LoadTerminalCommit, ScopedSkillRoot, SkillResourceReadRequest,
    StateStorePort,
};

/// Default single-response resource byte cap (`131072` bytes).
pub const DEFAULT_RESOURCE_MAX_BYTES: usize = 131_072;

/// Injected ports required by load staging, terminal confirmation, and resource reads.
pub struct LoadDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Trusted filesystem port with handle-bound containment observations.
    pub fs: &'a dyn LibraryFsPort,
    /// Clock source.
    pub clock: &'a dyn ClockPort,
}

/// Phase 1 request to stage canonical `SKILL.md` bytes (never confirms delivery).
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
    /// Inclusive delivery deadline in milliseconds.
    pub deadline_ms: i64,
}

/// Output returned by `stage_skill_load`.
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
    /// True ONLY when `RequestLoad` transitioned to `LoadPending` cleanly.
    pub load_staged: bool,
    /// Persisted status (`"load_requested"` or `"rejected"`), omitted when unbound.
    pub delivery_state: Option<&'static str>,
}

/// Phase 2 authenticated post-serialization model-visible receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmLoadRequest {
    /// Target verified session reference.
    pub session: SessionRef,
    /// Target scoped skill key.
    pub skill_key: SkillKey,
    /// Correlated invocation ID from `stage_skill_load`.
    pub invocation_id: u64,
    /// Channel (`Mcp` or `Cli`).
    pub channel: DeliveryChannel,
    /// Model-visible canonical UTF-8 byte count attested by host bridge.
    pub model_visible_bytes: u64,
    /// Model-visible canonical SHA-256 digest attested by host bridge.
    pub model_visible_sha256: String,
    /// Host receipt timestamp in milliseconds.
    pub receipt_ts_ms: i64,
    /// Confirmed whole-file untransformed visibility.
    pub whole_untransformed: bool,
    /// Authenticated event timestamp in milliseconds.
    pub event_ts_ms: i64,
}

/// Outcome returned by `confirm_skill_load_terminal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmLoadOutcome {
    /// Actual FSM transition outcome returned by the store.
    pub transition: TransitionOutcome,
    /// Persisted delivery state label (`"delivered"` iff `Applied`).
    pub delivery_state: &'static str,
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
    /// Relative path strictly inside the selected skill directory.
    pub rel_path: String,
    /// Optional expected catalog fingerprint pin.
    pub expected_fingerprint: Option<String>,
    /// Starting UTF-8 byte offset (`0` default).
    pub offset_bytes: usize,
    /// Optional maximum UTF-8 bytes returned (capped at `131072`).
    pub max_bytes: Option<usize>,
}

/// Output returned by `read_skill_resource` (strictly non-delivering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResourceOutput {
    /// Owning skill identifier.
    pub skill_id: String,
    /// Contained relative path inside the skill directory.
    pub rel_path: String,
    /// Sliced UTF-8 content window.
    pub content: String,
    /// Resource SHA-256 digest.
    pub sha256: String,
    /// Scoped catalog fingerprint bound to this resource read.
    pub catalog_fingerprint: String,
    /// Total file length in bytes.
    pub total_bytes: u64,
    /// Byte offset where this window started.
    pub offset_bytes: usize,
    /// Next UTF-8 scalar offset, or `None` at EOF.
    pub next_offset: Option<usize>,
    /// True when the returned window omits bytes before or after it.
    pub truncated: bool,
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
            detail: format!("path escapes skill directory: {target}"),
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

fn skill_dir_from_rel(rel_path: &str) -> &str {
    match rel_path.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

fn slice_utf8_window(
    content: &str,
    offset: usize,
    max_bytes: usize,
) -> Result<(String, Option<usize>, bool), ApplicationError> {
    if offset > content.len() || !content.is_char_boundary(offset) {
        return Err(ApplicationError::InvalidArgs(
            "offset_bytes must lie on a UTF-8 scalar boundary within file bounds".into(),
        ));
    }
    let cap = max_bytes.clamp(1, DEFAULT_RESOURCE_MAX_BYTES);
    let mut end = offset.saturating_add(cap).min(content.len());
    while end > offset && !content.is_char_boundary(end) {
        end -= 1;
    }
    let next_offset = (end < content.len()).then_some(end);
    let truncated = offset > 0 || end < content.len();
    Ok((content[offset..end].to_string(), next_offset, truncated))
}

fn load_and_verify_skill_file(
    deps: &LoadDeps<'_>,
    req: &LoadSkillRequest,
) -> Result<
    (
        crate::ports::IndexedSkillRecord,
        crate::ports::ReadFileResult,
    ),
    ApplicationError,
> {
    let record = deps
        .store
        .load_skill_record(&req.project_root, &req.skill_id)?
        .ok_or_else(|| ApplicationError::SkillNotFound(req.skill_id.clone()))?;
    if let Some(expected) = req.expected_fingerprint.as_deref()
        && expected != record.key.version_hash
    {
        return Err(ApplicationError::FingerprintMismatch(req.skill_id.clone()));
    }
    let read = deps.fs.read_contained_file(&req.root, &record.rel_path)?;
    map_walk_outcome(
        walk_observations(
            read.root_obj_id,
            &read.root_name,
            &record.rel_path,
            &read.observations,
        ),
        &record.rel_path,
    )?;
    if read.sha256 != record.digest {
        return Err(ApplicationError::FingerprintMismatch(req.skill_id.clone()));
    }
    Ok((record, read))
}

/// Phase 1: stages canonical `SKILL.md` bytes and commits `RequestLoad` without confirming delivery.
pub fn stage_skill_load(
    deps: &LoadDeps<'_>,
    req: &LoadSkillRequest,
) -> Result<LoadSkillOutput, ApplicationError> {
    let (record, read) = load_and_verify_skill_file(deps, req)?;
    let (load_staged, delivery_state) = match req.session.as_ref() {
        None => (false, None),
        Some(sref) => {
            let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
            let outcome = deps.store.stage_load_request(
                sref,
                &record.key,
                PendingSlot {
                    invocation_id: req.invocation_id,
                    channel: req.channel,
                    version_hash: record.key.version_hash.clone(),
                    generation: sref.generation,
                    expected_bytes: read.total_bytes,
                    expected_digest: read.sha256.clone(),
                    deadline_ms: req.deadline_ms,
                    whole_file: true,
                    tool_id: None,
                },
                now_i64,
            )?;
            let staged = outcome == TransitionOutcome::Applied;
            (
                staged,
                Some(if staged { "load_requested" } else { "rejected" }),
            )
        }
    };
    Ok(LoadSkillOutput {
        scope_root_id: record.key.scope_root_id,
        skill_id: record.key.skill_id,
        content: read.content,
        file_sha256: read.sha256,
        content_fingerprint: record.key.version_hash,
        total_bytes: read.total_bytes,
        load_staged,
        delivery_state,
    })
}

/// Phase 2: ingresses a separate authenticated post-serialization delivery receipt.
pub fn confirm_skill_load_terminal(
    deps: &LoadDeps<'_>,
    req: &ConfirmLoadRequest,
) -> Result<ConfirmLoadOutcome, ApplicationError> {
    let transition = deps.store.apply_load_terminal_report(&LoadTerminalCommit {
        session: req.session.clone(),
        key: req.skill_key.clone(),
        invocation_id: req.invocation_id,
        channel: req.channel,
        payload: TerminalPayload::FullSuccess {
            digest: req.model_visible_sha256.clone(),
            bytes: req.model_visible_bytes,
            receipt_ts_ms: req.receipt_ts_ms,
            whole_untransformed: req.whole_untransformed,
        },
        native_witness: None,
        event_ts_ms: req.event_ts_ms,
    })?;
    let delivery_state = if transition == TransitionOutcome::Applied {
        "delivered"
    } else {
        "rejected"
    };
    Ok(ConfirmLoadOutcome {
        transition,
        delivery_state,
    })
}

fn validate_resource_rel_path(rel_path: &str) -> Result<(), ApplicationError> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.contains('\\')
        || rel_path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(ApplicationError::ContainmentDenied {
            code: "SYMLINK_ESCAPE",
            detail: format!("resource path escapes skill directory: {rel_path}"),
        });
    }
    Ok(())
}

fn resolve_resource_record(
    deps: &LoadDeps<'_>,
    req: &ReadResourceRequest,
) -> Result<crate::ports::IndexedSkillRecord, ApplicationError> {
    if req.offset_bytes > 0 && req.expected_fingerprint.is_none() {
        return Err(ApplicationError::InvalidArgs(
            "expected_fingerprint is required when offset_bytes > 0".into(),
        ));
    }
    validate_resource_rel_path(&req.rel_path)?;
    let record = deps
        .store
        .load_skill_record(&req.project_root, &req.skill_id)?
        .ok_or_else(|| ApplicationError::SkillNotFound(req.skill_id.clone()))?;
    if let Some(expected) = req.expected_fingerprint.as_deref()
        && expected != record.key.version_hash
    {
        return Err(ApplicationError::FingerprintMismatch(req.skill_id.clone()));
    }
    Ok(record)
}

/// Reads a bounded resource window strictly inside the selected skill's canonical directory.
pub fn read_skill_resource(
    deps: &LoadDeps<'_>,
    req: &ReadResourceRequest,
) -> Result<ReadResourceOutput, ApplicationError> {
    let record = resolve_resource_record(deps, req)?;
    let skill_dir = skill_dir_from_rel(&record.rel_path);
    let read = deps
        .fs
        .read_skill_resource_file(&SkillResourceReadRequest {
            root: req.root.clone(),
            skill_dir_rel_path: skill_dir.to_string(),
            resource_rel_path: req.rel_path.clone(),
        })?;
    let expected_rel = format!("{skill_dir}/{}", req.rel_path);
    map_walk_outcome(
        walk_observations(
            read.root_obj_id,
            &read.root_name,
            &expected_rel,
            &read.observations,
        ),
        &req.rel_path,
    )?;
    let max_bytes = req.max_bytes.unwrap_or(DEFAULT_RESOURCE_MAX_BYTES);
    let (content, next_offset, truncated) =
        slice_utf8_window(&read.content, req.offset_bytes, max_bytes)?;
    Ok(ReadResourceOutput {
        skill_id: record.key.skill_id,
        rel_path: req.rel_path.clone(),
        content,
        sha256: read.sha256,
        catalog_fingerprint: record.key.version_hash,
        total_bytes: read.total_bytes,
        offset_bytes: req.offset_bytes,
        next_offset,
        truncated,
    })
}
