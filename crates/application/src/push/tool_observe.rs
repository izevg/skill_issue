//! Tool observation use case: `ReadGuard` verification, native delivery, and `TouchSet` updates.

use skill_issue_domain::governor::{
    NativeOrigin, NativePromotionInput, ReadClass, ReadFileFacts, Visibility, classify_read_file,
    classify_shell_command, map_workspace_path, verify_native_promotion,
};
use skill_issue_domain::session::{
    DeliveryChannel, SessionRef, SkillKey, TerminalPayload, TerminalReport, TransitionOutcome,
};

use crate::ports::{ClockPort, LibraryFsPort, StateStorePort};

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
    /// Expected canonical path of the active skill artifact.
    pub expected_path: String,
    /// Expected active catalog file handle ID.
    pub expected_handle: u64,
    /// Observed canonical path read by the tool.
    pub canonical_path: String,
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
    /// Optional workspace-relative path for zero-HTTP `TouchSet` recording.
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
    /// Recorded strong/weak workspace domain bits in `TouchFocus` (zero HTTP).
    TouchRecorded {
        /// Strong bits OR-set.
        strong: u64,
        /// Weak bits OR-set.
        weak: u64,
    },
    /// Observed read was partial/filtered/unverifiable or lacked authenticated receipt.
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
    }
}

fn record_workspace_touch(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
) -> ToolObserveOutcome {
    let Some(rel_path) = req.workspace_rel_path.as_deref() else {
        return ToolObserveOutcome::NoOp;
    };
    let touch = map_workspace_path(rel_path);
    if touch.is_empty() {
        return ToolObserveOutcome::NoOp;
    }
    let mut registry = match deps.store.load_registry() {
        Ok(reg) => reg,
        Err(err) => return ToolObserveOutcome::Degraded(err.to_string()),
    };
    let event_ms = u64::try_from(req.event_ts_ms.max(0)).unwrap_or(deps.clock.now_ms());
    registry.record_touch(&req.session, touch, event_ms);
    if let Err(err) = deps.store.save_registry(&registry) {
        return ToolObserveOutcome::Degraded(err.to_string());
    }
    ToolObserveOutcome::TouchRecorded {
        strong: touch.strong,
        weak: touch.weak,
    }
}

fn apply_verified_witness(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    receipt: &HostReceiptEvidence,
    witness: &skill_issue_domain::governor::VerifiedNativeReadWitness,
    digest: String,
    utf8_bytes: u64,
) -> ToolObserveOutcome {
    let mut registry = match deps.store.load_registry() {
        Ok(reg) => reg,
        Err(err) => return ToolObserveOutcome::Degraded(err.to_string()),
    };
    let applied = match receipt.origin {
        NativeOrigin::PendingLoad => registry.apply_load_terminal(
            TerminalReport {
                target: &req.session,
                key: &receipt.skill_key,
                invocation_id: receipt.invocation_id,
                channel: DeliveryChannel::Native,
                payload: TerminalPayload::FullSuccess {
                    digest,
                    bytes: utf8_bytes,
                    receipt_ts_ms: receipt.receipt_ts_ms,
                    whole_untransformed: true,
                },
                native_witness: Some(witness),
            },
            req.event_ts_ms,
        ),
        NativeOrigin::Unsolicited => registry.apply_native_read(
            &req.session,
            &receipt.skill_key,
            witness,
            receipt.receipt_ts_ms,
            req.event_ts_ms,
        ),
    };
    if applied != TransitionOutcome::Applied {
        return ToolObserveOutcome::NoOp;
    }
    if let Err(err) = deps.store.save_registry(&registry) {
        return ToolObserveOutcome::Degraded(err.to_string());
    }
    match receipt.origin {
        NativeOrigin::PendingLoad => ToolObserveOutcome::DeliveredPending,
        NativeOrigin::Unsolicited => ToolObserveOutcome::DeliveredUnsolicited,
    }
}

fn try_promote_native(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    syntax: ReadClass<&str>,
    receipt: &HostReceiptEvidence,
) -> ToolObserveOutcome {
    let stat = match deps.fs.stat_skill_artifact(&receipt.canonical_path) {
        Ok(Some(s)) => s,
        Ok(None) => return ToolObserveOutcome::NoOp,
        Err(err) => return ToolObserveOutcome::Degraded(err.to_string()),
    };
    let visible = match req.input {
        ToolInput::ReadFile { visible, .. } | ToolInput::ShellCommand { visible, .. } => visible,
    };
    let Some(witness) = verify_native_promotion(&NativePromotionInput {
        syntax,
        origin: receipt.origin,
        pending_origin_retained: receipt.pending_origin_retained,
        pending_slot_matches: receipt.pending_slot_matches,
        canonical_path: &stat.canonical_path,
        expected_path: &receipt.expected_path,
        file_handle: stat.file_handle,
        expected_handle: receipt.expected_handle,
        root_id: &receipt.skill_key.scope_root_id,
        expected_root_id: &receipt.skill_key.scope_root_id,
        catalog_version: &receipt.skill_key.version_hash,
        expected_catalog_version: &receipt.skill_key.version_hash,
        utf8_bytes: stat.utf8_bytes,
        expected_utf8_bytes: stat.utf8_bytes,
        digest: &stat.digest,
        expected_digest: &stat.digest,
        visible,
        session: &req.session,
        scoped_skill_key: &receipt.skill_key,
        receipt_ts_ms: receipt.receipt_ts_ms,
        tool_id: &req.tool_id,
    }) else {
        return ToolObserveOutcome::NoOp;
    };
    apply_verified_witness(deps, req, receipt, &witness, stat.digest, stat.utf8_bytes)
}

/// Processes a tool observation strictly with zero HTTP POSTs.
pub fn handle_tool_observed(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
) -> ToolObserveOutcome {
    let syntax = classify_input(&req.input);
    if matches!(syntax, ReadClass::FullReadCandidate(_))
        && let Some(receipt) = req.host_receipt.as_ref()
    {
        let promoted = try_promote_native(deps, req, syntax, receipt);
        if promoted != ToolObserveOutcome::NoOp {
            return promoted;
        }
    }
    record_workspace_touch(deps, req)
}
