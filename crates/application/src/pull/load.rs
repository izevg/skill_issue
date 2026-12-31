//! Two-phase contained skill loading and skill-directory-contained resource reading.

use skill_issue_domain::safety::{PinnedFileIdentity, WalkOutcome, walk_observations};
use skill_issue_domain::session::{
    DeliveryChannel, PendingSlot, SessionRef, SkillKey, TerminalPayload, TransitionOutcome,
};

use crate::ApplicationError;
use crate::ports::{
    ClockPort, IndexedSkillRecord, LibraryFsPort, LoadStageCommit, LoadStageOutcome,
    LoadTerminalCommit, ReadFileResult, ScopedSkillRoot, StateStorePort,
};

mod resources;
mod sections;
pub use resources::{ReadResourceOutput, ReadResourceRequest, read_skill_resource};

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
    /// Outcome of the stage transaction when bound.
    pub stage_outcome: Option<LoadStageOutcome>,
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

fn map_walk_outcome(
    outcome: WalkOutcome,
    target: &str,
) -> Result<PinnedFileIdentity, ApplicationError> {
    match outcome {
        WalkOutcome::Ok { identity } => Ok(identity),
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

fn load_record(
    deps: &LoadDeps<'_>,
    project: &str,
    skill: &str,
    claimed_root: &ScopedSkillRoot,
) -> Result<(IndexedSkillRecord, ScopedSkillRoot), ApplicationError> {
    let record = deps
        .store
        .load_skill_record(project, skill)?
        .filter(|record| record.available)
        .ok_or_else(|| ApplicationError::SkillNotFound(skill.to_string()))?;
    let root = deps
        .store
        .load_skill_root(&record.key.scope_root_id)?
        .filter(|root| {
            root == claimed_root && root.project_key.as_ref().is_none_or(|key| key == project)
        })
        .ok_or_else(|| ApplicationError::FingerprintMismatch(skill.to_string()))?;
    Ok((record, root))
}

fn read_catalog_file(
    fs: &dyn LibraryFsPort,
    root: &ScopedSkillRoot,
    record: &IndexedSkillRecord,
) -> Result<(ReadFileResult, PinnedFileIdentity), ApplicationError> {
    let read = fs.read_contained_file(root, &record.rel_path)?;
    let identity = map_walk_outcome(
        walk_observations(
            read.root_obj_id,
            &read.root_name,
            &record.rel_path,
            &read.observations,
        ),
        &record.rel_path,
    )?;
    if identity.file_handle != read.file_obj_id {
        return Err(ApplicationError::FingerprintMismatch(
            record.key.skill_id.clone(),
        ));
    }
    Ok((read, identity))
}

pub(super) use skill_issue_domain::identity::encode_length_framed as encode_field;

fn parse_sha256_bytes(raw: &str) -> Option<[u8; 32]> {
    let sha = raw.strip_prefix("sha256:").unwrap_or(raw);
    if sha.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (pair, slot) in sha.as_bytes().as_chunks::<2>().0.iter().zip(out.iter_mut()) {
        let high = char::from(pair[0]).to_digit(16)?;
        let low = char::from(pair[1]).to_digit(16)?;
        *slot = ((high << 4) + low) as u8;
    }
    Some(out)
}

fn manifest_fingerprint(
    fs: &dyn LibraryFsPort,
    read: &ReadFileResult,
    record: &IndexedSkillRecord,
) -> Result<String, ApplicationError> {
    let mismatch = || ApplicationError::FingerprintMismatch(record.key.skill_id.clone());
    let mut entries = record.resources.clone();
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let mut encoded_entries: Vec<(&str, [u8; 32])> = Vec::with_capacity(entries.len());
    for entry in &entries {
        let digest = parse_sha256_bytes(&entry.sha256).ok_or_else(mismatch)?;
        encoded_entries.push((entry.rel_path.as_str(), digest));
    }
    let input = skill_issue_domain::identity::encode_skill_content_v1(
        read.content.as_bytes(),
        &encoded_entries,
    )
    .map_err(|_| mismatch())?;
    Ok(format!("sha256:{}", fs.sha256_hex(&input)))
}

fn commit_stage(
    deps: &LoadDeps<'_>,
    req: &LoadSkillRequest,
    record: &IndexedSkillRecord,
    root: &ScopedSkillRoot,
    read: &ReadFileResult,
) -> Result<Option<LoadStageOutcome>, ApplicationError> {
    let Some(session) = req.session.as_ref() else {
        return Ok(None);
    };
    let outcome = deps.store.stage_load_request(&LoadStageCommit {
        session: session.clone(),
        key: record.key.clone(),
        root: root.clone(),
        rel_path: record.rel_path.clone(),
        resources: record.resources.clone(),
        slot: PendingSlot {
            invocation_id: req.invocation_id,
            channel: req.channel,
            version_hash: record.key.version_hash.clone(),
            generation: session.generation,
            expected_bytes: read.total_bytes,
            expected_digest: record.digest.clone(),
            deadline_ms: req.deadline_ms,
            whole_file: true,
            tool_id: None,
        },
        event_ts_ms: i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX),
    })?;
    match outcome {
        LoadStageOutcome::Staged | LoadStageOutcome::AlreadyDelivered => Ok(Some(outcome)),
        LoadStageOutcome::CatalogMismatch => {
            Err(ApplicationError::FingerprintMismatch(req.skill_id.clone()))
        }
        other => Err(ApplicationError::SessionBindingConflict(format!(
            "load staging refused: {other:?}"
        ))),
    }
}

fn verify_catalog_bytes(
    fs: &dyn LibraryFsPort,
    read: &ReadFileResult,
    record: &IndexedSkillRecord,
) -> Result<(), ApplicationError> {
    let file_sha = format!("sha256:{}", fs.sha256_hex(read.content.as_bytes()));
    let finger = manifest_fingerprint(fs, read, record)?;
    if read.total_bytes != read.content.len() as u64
        || record.bytes != read.total_bytes
        || record.digest != file_sha
        || record.key.version_hash != finger
    {
        return Err(ApplicationError::FingerprintMismatch(
            record.key.skill_id.clone(),
        ));
    }
    Ok(())
}

/// Phase 1: stages canonical `SKILL.md` bytes and commits `RequestLoad` without confirming delivery.
pub fn stage_skill_load(
    deps: &LoadDeps<'_>,
    req: &LoadSkillRequest,
) -> Result<LoadSkillOutput, ApplicationError> {
    super::status::verified_pull_scope(
        deps.store,
        req.session.as_ref(),
        &req.project_root,
        deps.clock.now_ms(),
    )?;
    let (record, root) = load_record(deps, &req.project_root, &req.skill_id, &req.root)?;
    let (read, _) = read_catalog_file(deps.fs, &root, &record)?;
    verify_catalog_bytes(deps.fs, &read, &record)?;
    if req
        .expected_fingerprint
        .as_ref()
        .is_some_and(|expected| *expected != record.key.version_hash)
    {
        return Err(ApplicationError::FingerprintMismatch(req.skill_id.clone()));
    }
    let stage_outcome = commit_stage(deps, req, &record, &root, &read)?;
    let delivery_state = stage_outcome.map(|outcome| {
        if outcome == LoadStageOutcome::Staged {
            "load_requested"
        } else {
            "delivered"
        }
    });
    Ok(LoadSkillOutput {
        scope_root_id: record.key.scope_root_id,
        skill_id: record.key.skill_id,
        content: read.content,
        file_sha256: record.digest,
        content_fingerprint: record.key.version_hash,
        total_bytes: read.total_bytes,
        load_staged: stage_outcome == Some(LoadStageOutcome::Staged),
        stage_outcome,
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
        mcp_tool_id: None,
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

/// Deterministic skill resolution shared by pull `load_skill` and `PostToolUse` observation:
/// exact trimmed `skill_id`, then unique casefolded `skill_id`, unique casefolded display `name`,
/// or unique `<stem>-agent` suffix.
pub fn resolve_skill_record(
    store: &dyn StateStorePort,
    project: &str,
    raw_id: &str,
) -> Result<Option<IndexedSkillRecord>, ApplicationError> {
    let id = raw_id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    if let Some(exact) = store
        .load_skill_record(project, id)?
        .filter(|record| record.available)
    {
        return Ok(Some(exact));
    }
    let mut records = store.list_eligible_skills(project)?;
    let folded = id.to_lowercase();
    let suffix = format!("{folded}-agent");
    for predicate in [
        |record: &IndexedSkillRecord, key: &str| record.key.skill_id.to_lowercase() == key,
        |record: &IndexedSkillRecord, key: &str| record.name.to_lowercase() == key,
    ] {
        if let Some(index) = unique_skill_index(&records, |record| predicate(record, &folded)) {
            return Ok(Some(records.swap_remove(index)));
        }
    }
    Ok(unique_skill_index(&records, |record| {
        record.key.skill_id.to_lowercase() == suffix
    })
    .map(|index| records.swap_remove(index)))
}

fn unique_skill_index(
    records: &[IndexedSkillRecord],
    matches: impl Fn(&IndexedSkillRecord) -> bool,
) -> Option<usize> {
    let mut candidates = records
        .iter()
        .enumerate()
        .filter(|(_, record)| record.available && matches(record));
    let (index, _) = candidates.next()?;
    candidates.next().is_none().then_some(index)
}

#[cfg(test)]
mod tests {
    use super::parse_sha256_bytes;

    #[test]
    fn parses_a_mixed_case_catalog_digest() {
        // Arrange
        let digest = format!("sha256:{}", "Ad".repeat(32));

        // Act
        let result = parse_sha256_bytes(&digest);

        // Assert
        assert_eq!(result, Some([0xad; 32]));
    }

    #[test]
    fn rejects_nonhex_pairs_even_when_they_parse_as_unsigned_numbers() {
        // Arrange
        let digest = "+1".repeat(32);

        // Act
        let result = parse_sha256_bytes(&digest);

        // Assert
        assert_eq!(result, None);
    }
}
