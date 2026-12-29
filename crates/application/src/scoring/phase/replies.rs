//! Wire outcome classification and immediate fenced embargo recording.

use skill_issue_domain::breaker::{BatchChunkOutcome, CompletionOutcome, parse_retry_after};
use skill_issue_domain::governor::CommittedPermit;

use super::{ActiveLease, BatchRequest, BatchRunError, PhaseState, ScoringDeps};
use crate::ports::{BreakerFinalizeRequest, FenceResult, ScorerWireOutcome};

fn record_immediate_429(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    retry_after_raw: Option<&str>,
    auth: Option<&CommittedPermit>,
) -> Result<(), BatchRunError> {
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    let delta =
        retry_after_raw.map(|h| parse_retry_after(h, now_i64, req.breaker_params.cooldown_ms).0);
    let res = deps
        .store
        .finalize_breaker_outcome(&BreakerFinalizeRequest {
            endpoint_key: req.endpoint.canonical_identity().to_string(),
            params: req.breaker_params,
            fence: lease.fence.clone(),
            permit: lease.last_permit.clone(),
            after_embargo: None,
            paired_auth: auth.cloned(),
            outcome: CompletionOutcome::Http429 {
                retry_after_ms: delta,
            },
            now_ms: now_i64,
        })
        .map_err(BatchRunError::StoreError)?;
    match res {
        FenceResult::Accepted(updated) => {
            lease.embargo_permit = lease.last_permit.clone();
            lease.auth_finalized = auth.is_some();
            lease.retry_until_ms = updated.retry_until_ms;
            Ok(())
        }
        FenceResult::StaleFence => Err(BatchRunError::StaleFence),
    }
}

fn classify_error_wire(
    outcome: ScorerWireOutcome,
) -> (BatchChunkOutcome, String, Option<Option<String>>, bool) {
    match outcome {
        ScorerWireOutcome::Http429 { retry_after_raw } => (
            BatchChunkOutcome::TransportOrTransient,
            "HTTP 429 rate limited".into(),
            Some(retry_after_raw),
            true,
        ),
        ScorerWireOutcome::AuthError { status, detail } => (
            BatchChunkOutcome::Auth,
            format!("HTTP {status}: {detail}"),
            None,
            true,
        ),
        ScorerWireOutcome::Unsupported { status, detail } => (
            BatchChunkOutcome::Unsupported,
            format!("HTTP {status}: {detail}"),
            None,
            true,
        ),
        ScorerWireOutcome::TransportPolicyDenied(detail) => {
            (BatchChunkOutcome::PolicyDenied, detail, None, true)
        }
        ScorerWireOutcome::Timeout => (
            BatchChunkOutcome::TransportOrTransient,
            "scorer timeout".into(),
            None,
            true,
        ),
        ScorerWireOutcome::Http5xx { status, detail } => (
            BatchChunkOutcome::TransportOrTransient,
            format!("HTTP {status}: {detail}"),
            None,
            false,
        ),
        ScorerWireOutcome::Transport(detail) => {
            (BatchChunkOutcome::TransportOrTransient, detail, None, true)
        }
        ScorerWireOutcome::ParseError(detail) => (BatchChunkOutcome::BadChunk, detail, None, false),
        ScorerWireOutcome::Scores(_) => (
            BatchChunkOutcome::BadChunk,
            "empty usable score map".into(),
            None,
            false,
        ),
    }
}

pub(super) fn handle_wire_outcome(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    phase: &mut PhaseState,
    outcome: ScorerWireOutcome,
) -> Result<(), BatchRunError> {
    let (kind, detail, http_429, halt) = match outcome {
        ScorerWireOutcome::Scores(chunk) if !chunk.observations.is_empty() => {
            phase.observations.extend(chunk.observations);
            phase.outcomes.push(BatchChunkOutcome::Valid);
            return Ok(());
        }
        other => classify_error_wire(other),
    };
    let embargo = http_429.is_some();
    if kind == BatchChunkOutcome::Auth && phase.auth_permit.is_none() {
        phase.auth_permit = lease.last_permit.clone();
    }
    if let Some(retry_after_raw) = http_429.filter(|_| !phase.embargoed) {
        record_immediate_429(
            deps,
            req,
            lease,
            retry_after_raw.as_deref(),
            phase.auth_permit.as_ref(),
        )?;
        phase.embargoed = true;
    }
    phase.halted |= halt;
    phase.note_detail(kind, embargo, detail);
    phase.outcomes.push(kind);
    Ok(())
}
