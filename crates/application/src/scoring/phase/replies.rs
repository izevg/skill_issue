//! Wire outcome classification and immediate fenced embargo recording.

use skill_issue_domain::breaker::{
    BatchChunkOutcome, CompletionOutcome, RetryAfterDiagnostic, parse_retry_after,
};
use skill_issue_domain::governor::{CommittedPermit, resolve_observations};

use super::{ActiveLease, BatchRequest, BatchRunError, PhaseMode, PhaseState, ScoringDeps};
use crate::ports::{BreakerFinalizeRequest, FenceResult, ScorerWireOutcome};

pub(in crate::scoring) fn retry_after_outcome(
    raw: Option<&str>,
    now: i64,
    cooldown_ms: i64,
) -> (CompletionOutcome, Option<&'static str>) {
    let parsed = raw.map(|h| parse_retry_after(h, now, cooldown_ms));
    let retry_after_ms = parsed.map(|(ms, _)| ms);
    let diagnostic = parsed
        .filter(|(_, diag)| *diag == RetryAfterDiagnostic::OverflowSaturated)
        .map(|_| "retry_after_overflow_saturated");
    (CompletionOutcome::Http429 { retry_after_ms }, diagnostic)
}

fn record_immediate_429(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    retry_after_raw: Option<&str>,
    auth: Option<&CommittedPermit>,
) -> Result<Option<&'static str>, BatchRunError> {
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    let (outcome, overflow_diag) =
        retry_after_outcome(retry_after_raw, now_i64, req.breaker_params.cooldown_ms);
    let paired_auth = auth.filter(|_| !lease.auth_finalized).cloned();
    let res = deps
        .store
        .finalize_breaker_outcome(&BreakerFinalizeRequest {
            endpoint_key: req.endpoint.canonical_identity().to_string(),
            params: req.breaker_params,
            fence: lease.fence.clone(),
            permit: lease.last_permit.clone(),
            after_embargo: lease.embargo_permit.clone(),
            paired_auth: paired_auth.clone(),
            outcome,
            now_ms: now_i64,
        })
        .map_err(BatchRunError::StoreError)?;
    match res {
        FenceResult::Accepted(updated) => {
            lease.embargo_permit = lease.last_permit.clone();
            lease.auth_finalized |= paired_auth.is_some();
            lease.retry_until_ms = updated.retry_until_ms;
            Ok(overflow_diag)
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
        ScorerWireOutcome::TransportPolicyDenied(detail) => (
            BatchChunkOutcome::PolicyDenied,
            detail.to_string(),
            None,
            true,
        ),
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
            true,
        ),
        ScorerWireOutcome::Transport(detail) => {
            (BatchChunkOutcome::TransportOrTransient, detail, None, true)
        }
        ScorerWireOutcome::ParseError(detail) => (BatchChunkOutcome::BadChunk, detail, None, false),
        ScorerWireOutcome::Scores(_) | ScorerWireOutcome::Skipped(_) => (
            BatchChunkOutcome::BadChunk,
            "empty usable score map".into(),
            None,
            false,
        ),
    }
}

fn classify_scores_or_error(
    mode: PhaseMode,
    outcome: ScorerWireOutcome,
    phase: &mut PhaseState,
) -> Option<(BatchChunkOutcome, String, Option<Option<String>>, bool)> {
    let mode_name = match mode {
        PhaseMode::Noul => "noul",
        PhaseMode::Choice => "choice",
    };
    match outcome {
        ScorerWireOutcome::Scores(chunk) if !chunk.observations.is_empty() => {
            if resolve_observations(mode_name, &chunk.observations).is_ok() {
                phase.observations.extend(chunk.observations);
                phase.outcomes.push(BatchChunkOutcome::Valid);
                None
            } else {
                Some((
                    BatchChunkOutcome::BadChunk,
                    "choice_sentinel_invalid".into(),
                    None,
                    false,
                ))
            }
        }
        other => Some(classify_error_wire(other)),
    }
}

pub(super) fn handle_wire_outcome(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    phase: &mut PhaseState,
    event: (PhaseMode, usize, ScorerWireOutcome),
) -> Result<(), BatchRunError> {
    let (mode, chunk_idx, outcome) = event;
    if let ScorerWireOutcome::Skipped(reason) = outcome {
        return Err(BatchRunError::Skipped(reason));
    }
    let Some((kind, mut detail, http_429, halt)) = classify_scores_or_error(mode, outcome, phase)
    else {
        return Ok(());
    };
    let embargo = http_429.is_some();
    if kind == BatchChunkOutcome::Auth && phase.auth_permit.is_none() {
        phase.auth_permit = lease.last_permit.clone();
    }
    if let Some(retry_after_raw) = http_429 {
        if let Some(diag) = record_immediate_429(
            deps,
            req,
            lease,
            retry_after_raw.as_deref(),
            phase.auth_permit.as_ref(),
        )? {
            detail = format!("{detail} ({diag})");
        }
        phase.embargoed = true;
    }
    phase.halted |= halt;
    phase.note_detail(kind, embargo, chunk_idx, detail);
    phase.outcomes.push(kind);
    Ok(())
}
