//! Stage and terminal commit helpers for MCP `load_skill` tool observations.

use skill_issue_domain::governor::{
    McpDegradedDisposition, VerifiedMcpLoadWitness, derive_mcp_invocation_id,
};
use skill_issue_domain::session::{
    DeliveryChannel, PendingSlot, TerminalPayload, TransitionOutcome,
};

use crate::ApplicationError;
use crate::ports::{
    IndexedSkillRecord, LoadStageCommit, LoadStageOutcome, LoadTerminalCommit, ScopedSkillRoot,
};

use super::mcp_types::McpVisibilityReceipt;
use super::{ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest};

/// Default pending correlation deadline window for observed MCP load requests (30 seconds).
const MCP_OBSERVED_DEADLINE_MS: i64 = 30_000;

pub(super) struct ObservationTarget {
    pub record: IndexedSkillRecord,
    pub root: ScopedSkillRoot,
    pub bound_id: Option<u64>,
    pub witness: Option<VerifiedMcpLoadWitness>,
    pub disposition: McpDegradedDisposition,
}

fn matches_origin(
    receipt: &McpVisibilityReceipt,
    req: &ToolObserveRequest,
    target: &ObservationTarget,
    now_ms: i64,
) -> bool {
    let origin = &receipt.invocation;
    origin.session == req.session
        && origin.tool_id == req.tool_id
        && origin.bound_id == target.bound_id
        && origin.channel == DeliveryChannel::Mcp
        && origin.key == target.record.key
        && origin.event_ts_ms == req.event_ts_ms
        && (req.event_ts_ms.max(1)..=now_ms).contains(&receipt.receipt_ts_ms)
        && receipt.bytes == target.record.bytes
        && receipt.digest == target.record.digest
}

pub(super) fn commit_observation(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    target: ObservationTarget,
    receipt: Option<&McpVisibilityReceipt>,
) -> Result<ToolObserveOutcome, ApplicationError> {
    let now_ms = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    if req.event_ts_ms <= 0
        || req.event_ts_ms > now_ms
        || receipt.is_some_and(|vis| !matches_origin(vis, req, &target, now_ms))
    {
        return Ok(ToolObserveOutcome::NoOp);
    }
    let Some(invocation_id) = correlate(deps, req, &target, receipt.is_some())? else {
        return Ok(ToolObserveOutcome::NoOp);
    };
    let Some(payload) = terminal_payload(&target, receipt) else {
        return Ok(ToolObserveOutcome::LoadRequested);
    };
    apply_terminal(deps, req, target, invocation_id, payload)
}

fn apply_terminal(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    target: ObservationTarget,
    invocation_id: u64,
    payload: TerminalPayload,
) -> Result<ToolObserveOutcome, ApplicationError> {
    let delivered = matches!(payload, TerminalPayload::FullSuccess { .. });
    let outcome = deps.store.apply_load_terminal_report(&LoadTerminalCommit {
        session: req.session.clone(),
        key: target.record.key,
        invocation_id,
        channel: DeliveryChannel::Mcp,
        payload,
        native_witness: None,
        mcp_tool_id: target.bound_id.is_none().then(|| req.tool_id.clone()),
        event_ts_ms: req.event_ts_ms,
    })?;
    Ok(match outcome {
        TransitionOutcome::Applied if delivered => ToolObserveOutcome::DeliveredMcp,
        TransitionOutcome::Applied => ToolObserveOutcome::LoadUnknown,
        TransitionOutcome::NoOp => ToolObserveOutcome::NoOp,
    })
}

fn terminal_payload(
    target: &ObservationTarget,
    receipt: Option<&McpVisibilityReceipt>,
) -> Option<TerminalPayload> {
    match (&target.witness, receipt) {
        (Some(witness), Some(vis)) if vis.whole_untransformed => {
            Some(TerminalPayload::FullSuccess {
                digest: witness.digest().into(),
                bytes: witness.utf8_bytes(),
                receipt_ts_ms: vis.receipt_ts_ms,
                whole_untransformed: true,
            })
        }
        (Some(_), None) => None,
        _ if target.disposition == McpDegradedDisposition::Pending => None,
        _ if target.disposition == McpDegradedDisposition::Failed => {
            Some(TerminalPayload::Failed {
                reason: "mcp_load_failed".into(),
            })
        }
        _ => Some(TerminalPayload::Partial {
            reason: "mcp_load_partial_or_unverified".into(),
        }),
    }
}

fn stage_mcp_slot(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    record: &IndexedSkillRecord,
    root: &ScopedSkillRoot,
    invocation_id: u64,
) -> Result<LoadStageOutcome, ApplicationError> {
    let deadline_ms = req.event_ts_ms.saturating_add(MCP_OBSERVED_DEADLINE_MS);
    deps.store.stage_load_request(&LoadStageCommit {
        session: req.session.clone(),
        key: record.key.clone(),
        root: root.clone(),
        rel_path: record.rel_path.clone(),
        resources: record.resources.clone(),
        slot: PendingSlot {
            invocation_id,
            channel: DeliveryChannel::Mcp,
            version_hash: record.key.version_hash.clone(),
            generation: req.session.generation,
            expected_bytes: record.bytes,
            expected_digest: record.digest.clone(),
            deadline_ms,
            whole_file: true,
            tool_id: Some(req.tool_id.clone()),
        },
        event_ts_ms: req.event_ts_ms,
    })
}

fn correlate(
    deps: &ToolObserveDeps<'_>,
    req: &ToolObserveRequest,
    target: &ObservationTarget,
    confirmed: bool,
) -> Result<Option<u64>, ApplicationError> {
    Ok(match target.bound_id {
        Some(id) if confirmed => Some(id),
        Some(_) => None,
        None => {
            let id = derive_mcp_invocation_id(&req.session, &req.tool_id);
            let stage = stage_mcp_slot(deps, req, &target.record, &target.root, id)?;
            if !matches!(
                stage,
                LoadStageOutcome::Staged | LoadStageOutcome::OpenRequest
            ) {
                return Ok(None);
            }
            Some(id)
        }
    })
}
