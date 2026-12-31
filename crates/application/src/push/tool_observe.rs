//! Tool observation use case: strict `ReadGuard` touch gating and catalog-bound delivery.

mod mcp_commit;
mod mcp_load;
mod mcp_types;

pub use mcp_types::{McpInvocation, McpLoadPayload, McpLoadSkillObservation, McpVisibilityReceipt};

use skill_issue_domain::governor::{
    NativeOrigin, NativePromotionInput, ReadClass, ReadFileFacts, Visibility, classify_read_file,
    classify_shell_command, map_workspace_path, verify_native_promotion,
};
use skill_issue_domain::session::{
    DeliveryChannel, SessionRef, SkillKey, TerminalPayload, TransitionOutcome,
};

use crate::ports::{
    ClockPort, LibraryFsPort, LoadTerminalCommit, NativeReadCommit, StateStorePort,
};

/// Injected ports for handling observed tool invocations.
pub struct ToolObserveDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Trusted filesystem port for artifact stat verification.
    pub fs: &'a dyn LibraryFsPort,
    /// Clock source.
    pub clock: &'a dyn ClockPort,
}

/// Normalized tool invocation shape inspected by `ReadGuard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolInput {
    /// Structured native `read_file` call.
    ReadFile {
        /// Literal target path argument.
        path: String,
        /// Tool exit status (`None` when unknown).
        success: Option<bool>,
        /// Host-reported visibility completeness.
        visible: Visibility,
        /// True when a line/byte range or limit was requested.
        has_range: bool,
        /// True when a filter or transform option was requested.
        has_filter: bool,
    },
    /// Shell command invocation inspected non-recursively.
    ShellCommand {
        /// Raw shell command string.
        command: String,
        /// Tool exit status (`None` when unknown).
        success: Option<bool>,
        /// Host-reported visibility completeness.
        visible: Visibility,
    },
    /// Host-authenticated `PostToolUse` observation of an MCP `load_skill` call.
    McpLoadSkill {
        /// Parsed hook observation (never carries model-visibility proof by itself).
        observation: Box<McpLoadSkillObservation>,
        /// Independently verified host/bridge model-visibility receipt (`None` for plain CLI hooks).
        visibility_receipt: Option<Box<McpVisibilityReceipt>>,
    },
}

/// Authenticated model-visible receipt emitted by a trusted host bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReceiptEvidence {
    /// Claimed delivery origin (`PendingLoad` vs `Unsolicited`).
    pub origin: NativeOrigin,
    /// True if a retained `pending_load` origin exists for `(session, gen, tool_id)`.
    pub pending_origin_retained: bool,
    /// True if an active pending slot matches this invocation.
    pub pending_slot_matches: bool,
    /// Correlated load invocation ID when `origin == PendingLoad`.
    pub invocation_id: u64,
    /// Target scoped skill key.
    pub skill_key: SkillKey,
    /// Canonical path attested by the host receipt.
    pub observed_path: String,
    /// Opened file handle ID attested by the host receipt.
    pub observed_handle: u64,
    /// Observed UTF-8 byte count attested by the host receipt.
    pub observed_bytes: u64,
    /// Observed file digest attested by the host receipt.
    pub observed_digest: String,
    /// Immutable host receipt timestamp in milliseconds.
    pub receipt_ts_ms: i64,
}

/// Tool observation request submitted by a hook adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolObserveRequest {
    /// Verified harness-namespaced session reference.
    pub session: SessionRef,
    /// Immutable host tool-use identifier.
    pub tool_id: String,
    /// Normalized tool invocation facts.
    pub input: ToolInput,
    /// Optional host claim checked against the verified classified operand.
    pub workspace_rel_path: Option<String>,
    /// Optional authenticated host model-visible receipt for native delivery promotion.
    pub host_receipt: Option<HostReceiptEvidence>,
    /// Authenticated event timestamp in milliseconds.
    pub event_ts_ms: i64,
}

/// Outcome of processing a tool observation (always spends zero HTTP POSTs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolObserveOutcome {
    /// Promoted correlated pending load to `Delivered` via native receipt.
    DeliveredPending,
    /// Promoted unsolicited full native read to `Delivered`.
    DeliveredUnsolicited,
    /// Promoted cryptographically verified MCP `load_skill` observation to `Delivered`.
    DeliveredMcp,
    /// Recorded honest non-delivered `load_requested` state when response bytes were absent.
    LoadRequested,
    /// Recorded honest non-delivered `unknown` state for failed, truncated, or unverified MCP load.
    LoadUnknown,
    /// Recorded strong/weak workspace domain bits in `TouchFocus` (zero HTTP).
    TouchRecorded {
        /// Strong bits OR-set.
        strong: u64,
        /// Weak bits OR-set.
        weak: u64,
    },
    /// Observed read was partial/filtered/failed/unverifiable or lacked authenticated receipt.
    NoOp,
    /// Degraded safely when state store failed.
    Degraded(String),
}

fn classify_input(input: &ToolInput) -> ReadClass<&str> {
    match input {
        ToolInput::ReadFile {
            path,
            success,
            visible,
            has_range,
            has_filter,
        } => classify_read_file(ReadFileFacts {
            path,
            success: *success,
            visible: *visible,
            has_range: *has_range,
            has_filter: *has_filter,
        }),
        ToolInput::ShellCommand {
            command,
            success,
            visible,
        } => classify_shell_command(command, *success, *visible),
        ToolInput::McpLoadSkill { .. } => ReadClass::UnverifiableRead,
    }
}

fn workspace_operand<'a>(req: &ToolObserveRequest, syntax: &ReadClass<&'a str>) -> Option<&'a str> {
    if req.tool_id.is_empty() {
        return None;
    }
    match syntax {
        ReadClass::FullReadCandidate(operand) | ReadClass::PartialOrFilteredRead(operand) => {
            Some(*operand)
        }
        _ => None,
    }
}

fn inside_configured_skill_root(
    deps: &ToolObserveDeps<'_>,
    project_root: &str,
    rel_path: &str,
) -> Result<bool, crate::ApplicationError> {
    let full = std::path::Path::new(project_root).join(rel_path);
    for root in deps.store.list_skill_roots()? {
        if full.starts_with(std::path::Path::new(&root.root_path)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn resolve_touch_target(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    operand: &str,
) -> Result<Option<skill_issue_domain::governor::TouchSet>, crate::ApplicationError> {
    let Some(rel_path) = deps
        .fs
        .resolve_workspace_operand(&req.session.scope.project_root, operand)?
        .filter(|path| {
            req.workspace_rel_path
                .as_ref()
                .is_none_or(|claim| claim == path)
        })
    else {
        return Ok(None);
    };
    if inside_configured_skill_root(deps, &req.session.scope.project_root, &rel_path)? {
        return Ok(None);
    }
    let touch = map_workspace_path(&rel_path);
    Ok((!touch.is_empty()).then_some(touch))
}

fn record_workspace_touch(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    syntax: &ReadClass<&str>,
) -> ToolObserveOutcome {
    let Ok(event_ms) = u64::try_from(req.event_ts_ms) else {
        return ToolObserveOutcome::NoOp;
    };
    let Some(operand) = workspace_operand(req, syntax) else {
        return ToolObserveOutcome::NoOp;
    };
    let touch = match resolve_touch_target(deps, req, operand) {
        Ok(Some(touch)) => touch,
        Ok(None) => return ToolObserveOutcome::NoOp,
        Err(err) => return ToolObserveOutcome::Degraded(err.to_string()),
    };
    match deps
        .store
        .record_workspace_touch(&req.session, &req.tool_id, touch, event_ms)
    {
        Ok(true) => ToolObserveOutcome::TouchRecorded {
            strong: touch.strong,
            weak: touch.weak,
        },
        Ok(false) => ToolObserveOutcome::NoOp,
        Err(err) => ToolObserveOutcome::Degraded(err.to_string()),
    }
}

fn apply_verified_witness(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    receipt: &HostReceiptEvidence,
    witness: skill_issue_domain::governor::VerifiedNativeReadWitness,
) -> ToolObserveOutcome {
    let applied = match receipt.origin {
        NativeOrigin::PendingLoad => deps.store.apply_load_terminal_report(&LoadTerminalCommit {
            session: req.session.clone(),
            key: receipt.skill_key.clone(),
            invocation_id: receipt.invocation_id,
            channel: DeliveryChannel::Native,
            payload: TerminalPayload::FullSuccess {
                digest: receipt.observed_digest.clone(),
                bytes: receipt.observed_bytes,
                receipt_ts_ms: receipt.receipt_ts_ms,
                whole_untransformed: true,
            },
            mcp_tool_id: None,
            native_witness: Some(witness),
            event_ts_ms: req.event_ts_ms,
        }),
        NativeOrigin::Unsolicited => deps.store.apply_native_read_event(&NativeReadCommit {
            session: req.session.clone(),
            key: receipt.skill_key.clone(),
            witness,
            receipt_ts_ms: receipt.receipt_ts_ms,
            event_ts_ms: req.event_ts_ms,
        }),
    };
    match applied {
        Ok(TransitionOutcome::Applied) => match receipt.origin {
            NativeOrigin::PendingLoad => ToolObserveOutcome::DeliveredPending,
            NativeOrigin::Unsolicited => ToolObserveOutcome::DeliveredUnsolicited,
        },
        Ok(TransitionOutcome::NoOp) => ToolObserveOutcome::NoOp,
        Err(err) => ToolObserveOutcome::Degraded(err.to_string()),
    }
}

fn join_root_rel_path(root_path: &str, rel_path: &str) -> String {
    let (sep, other) = if root_path.contains('\\') {
        ("\\", '/')
    } else {
        ("/", '\\')
    };
    let mut joined = root_path.trim_end_matches(['/', '\\']).to_owned();
    let rel = rel_path.trim_start_matches(['/', '\\']);
    if !rel.is_empty() {
        joined.push_str(sep);
        joined.push_str(&rel.replace(other, sep));
    }
    joined
}

pub(super) fn stat_active_artifact(
    fs: &dyn LibraryFsPort,
    store: &dyn StateStorePort,
    record: &crate::ports::IndexedSkillRecord,
) -> Result<Option<crate::ports::ArtifactStat>, crate::ApplicationError> {
    let Some(root) = store.load_skill_root(&record.key.scope_root_id)? else {
        return Ok(None);
    };
    let path = join_root_rel_path(&root.root_path, &record.rel_path);
    fs.stat_skill_artifact(&root.scope_root_id, &path)
}

fn try_promote_native(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    syntax: ReadClass<&str>,
    receipt: &HostReceiptEvidence,
) -> ToolObserveOutcome {
    match verify_active_receipt(deps, req, syntax, receipt) {
        Ok(Some(witness)) => apply_verified_witness(deps, req, receipt, witness),
        Ok(None) => ToolObserveOutcome::NoOp,
        Err(err) => ToolObserveOutcome::Degraded(err.to_string()),
    }
}

fn verify_active_receipt(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    syntax: ReadClass<&str>,
    receipt: &HostReceiptEvidence,
) -> Result<Option<skill_issue_domain::governor::VerifiedNativeReadWitness>, crate::ApplicationError>
{
    let Some(record) = deps
        .store
        .load_skill_record(&req.session.scope.project_root, &receipt.skill_key.skill_id)?
        .filter(|record| record.available && record.key == receipt.skill_key)
    else {
        return Ok(None);
    };
    Ok(stat_active_artifact(deps.fs, deps.store, &record)?
        .filter(|stat| stat.digest == record.digest && stat.utf8_bytes == record.bytes)
        .and_then(|stat| verify_receipt(req, syntax, receipt, &record, &stat)))
}

fn verify_receipt(
    req: &ToolObserveRequest,
    syntax: ReadClass<&str>,
    receipt: &HostReceiptEvidence,
    record: &crate::ports::IndexedSkillRecord,
    expected: &crate::ports::ArtifactStat,
) -> Option<skill_issue_domain::governor::VerifiedNativeReadWitness> {
    let visible = match req.input {
        ToolInput::ReadFile { visible, .. } | ToolInput::ShellCommand { visible, .. } => visible,
        ToolInput::McpLoadSkill { .. } => Visibility::Unknown,
    };
    verify_native_promotion(&NativePromotionInput {
        syntax,
        origin: receipt.origin,
        pending_origin_retained: receipt.pending_origin_retained,
        pending_slot_matches: receipt.pending_slot_matches,
        canonical_path: &receipt.observed_path,
        expected_path: &expected.canonical_path,
        file_handle: receipt.observed_handle,
        expected_handle: expected.file_handle,
        root_id: &receipt.skill_key.scope_root_id,
        expected_root_id: &record.key.scope_root_id,
        catalog_version: &receipt.skill_key.version_hash,
        expected_catalog_version: &record.key.version_hash,
        utf8_bytes: receipt.observed_bytes,
        expected_utf8_bytes: record.bytes,
        digest: &receipt.observed_digest,
        expected_digest: &record.digest,
        visible,
        session: &req.session,
        scoped_skill_key: &receipt.skill_key,
        receipt_ts_ms: receipt.receipt_ts_ms,
        tool_id: &req.tool_id,
    })
}

/// Processes a tool observation strictly with zero HTTP POSTs.
pub fn handle_tool_observed(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
) -> ToolObserveOutcome {
    if let ToolInput::McpLoadSkill {
        observation,
        visibility_receipt,
    } = &req.input
    {
        return mcp_load::handle_mcp_load_observed(
            deps,
            req,
            observation,
            visibility_receipt.as_deref(),
        );
    }
    let syntax = classify_input(&req.input);
    if matches!(syntax, ReadClass::FullReadCandidate(_))
        && let Some(receipt) = req.host_receipt.as_ref()
    {
        let promoted = try_promote_native(deps, req, syntax.clone(), receipt);
        if promoted != ToolObserveOutcome::NoOp {
            return promoted;
        }
    }
    record_workspace_touch(deps, req, &syntax)
}

#[cfg(test)]
mod tests {
    use super::join_root_rel_path;

    #[test]
    fn join_root_rel_path_preserves_posix_and_windows_separators() {
        assert_eq!(
            join_root_rel_path("/home/dev/.agents/skills", "sql-opt/SKILL.md"),
            "/home/dev/.agents/skills/sql-opt/SKILL.md"
        );
        assert_eq!(
            join_root_rel_path("/home/dev/.agents/skills/", "/sql-opt\\SKILL.md"),
            "/home/dev/.agents/skills/sql-opt/SKILL.md"
        );
        assert_eq!(
            join_root_rel_path(r"C:\Users\dev\.agents\skills", "sql-opt/SKILL.md"),
            r"C:\Users\dev\.agents\skills\sql-opt\SKILL.md"
        );
        assert_eq!(
            join_root_rel_path(r"C:\Users\dev\.agents\skills\", r"\sql-opt/SKILL.md"),
            r"C:\Users\dev\.agents\skills\sql-opt\SKILL.md"
        );
        assert_eq!(
            join_root_rel_path("/home/dev/.agents/skills", ""),
            "/home/dev/.agents/skills"
        );
    }
}
