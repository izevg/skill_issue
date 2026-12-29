//! Per-phase chunk/group execution, transactional permit debit, and fenced 429/auth handling.

use skill_issue_domain::breaker::{
    BatchChunkOutcome, BatchReduction, BreakerParams, CompletionOutcome, parse_retry_after,
};
use skill_issue_domain::governor::{CachedObservation, GrantRequest, SkipReason};

use super::key_builder::{
    CHOICE_GROUP_SIZE, NOUL_CHUNK_SIZE, encode_choice_wire_body, encode_noul_wire_body,
};
use super::pipeline::{BatchRequest, BatchRunError, ScoringDeps};
use crate::ports::{
    BreakerFence, BreakerFinalizeRequest, ChoiceGroupRequest, FenceResult, NoulChunkRequest,
    PermitAdmission, PostDebitRequest, ProbeFence, ScoredCandidateItem, ScorerWireOutcome,
};

pub(super) struct ActiveLease {
    pub(super) owner: Option<String>,
    pub(super) epoch: u64,
    pub(super) retry_until_ms: i64,
}

pub(super) struct PhaseState {
    pub(super) posts_sent: u32,
    pub(super) embargoed: bool,
    pub(super) halted: bool,
    pub(super) outcomes: Vec<BatchChunkOutcome>,
    pub(super) observations: Vec<CachedObservation>,
    pub(super) first_detail: Option<String>,
}

impl PhaseState {
    fn new() -> Self {
        Self {
            posts_sent: 0,
            embargoed: false,
            halted: false,
            outcomes: Vec::new(),
            observations: Vec::new(),
            first_detail: None,
        }
    }

    fn note_detail(&mut self, msg: String) {
        if self.first_detail.is_none() {
            self.first_detail = Some(msg);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PhaseMode {
    Noul,
    Choice,
}

fn check_reauthorized_policy(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
) -> Result<bool, BatchRunError> {
    let ep_key = req.endpoint.canonical_identity();
    let live = deps
        .config
        .load_endpoint_privacy(ep_key)
        .map_err(|_| BatchRunError::Skipped(SkipReason::PreflightDenied))?;
    if live.policy_revision != req.privacy.policy_revision
        || !live.allow_current_request
        || !live.allow_catalog_metadata
    {
        return Err(BatchRunError::Skipped(SkipReason::PreflightDenied));
    }
    Ok(live.allow_auth)
}

fn admit_one_post(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &ActiveLease,
) -> Result<(), BatchRunError> {
    let now_ms = deps.clock.now_ms();
    let retry_until_ms = u64::try_from(lease.retry_until_ms.max(0)).unwrap_or(0);
    let probe_fence = lease.owner.as_ref().map(|owner| ProbeFence {
        owner: owner.clone(),
        epoch: lease.epoch,
    });
    let debit_req = PostDebitRequest {
        endpoint_key: req.endpoint.canonical_identity().to_string(),
        grant: GrantRequest {
            scope: req.scope.clone(),
            now_ms,
            retry_until_ms,
            breaker_allowed: true,
            deadline_ms: req.deadline_ms,
            durable_available: true,
            config: *req.invocation,
        },
        probe_fence,
    };
    match deps
        .store
        .admit_and_consume_post_permit(&debit_req)
        .map_err(BatchRunError::StoreError)?
    {
        PermitAdmission::Admitted(_) => Ok(()),
        PermitAdmission::Denied(reason) => Err(BatchRunError::Skipped(reason)),
    }
}

fn record_immediate_429(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    retry_after_raw: Option<&str>,
) -> Result<(), BatchRunError> {
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    let delta =
        retry_after_raw.map(|h| parse_retry_after(h, now_i64, req.breaker_params.cooldown_ms).0);
    let res = deps
        .store
        .finalize_breaker_outcome(&BreakerFinalizeRequest {
            endpoint_key: req.endpoint.canonical_identity().to_string(),
            params: req.breaker_params,
            fence: BreakerFence {
                owner: lease.owner.clone(),
                epoch: lease.epoch,
            },
            outcome: CompletionOutcome::Http429 {
                retry_after_ms: delta,
            },
            now_ms: now_i64,
        })
        .map_err(BatchRunError::StoreError)?;
    match res {
        FenceResult::Accepted(updated) => {
            lease.epoch = updated.epoch;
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
            false,
        ),
        ScorerWireOutcome::TransportPolicyDenied(detail) => {
            (BatchChunkOutcome::PolicyDenied, detail, None, true)
        }
        ScorerWireOutcome::Timeout => (
            BatchChunkOutcome::TransportOrTransient,
            "scorer timeout".into(),
            None,
            false,
        ),
        ScorerWireOutcome::Http5xx { status, detail } => (
            BatchChunkOutcome::TransportOrTransient,
            format!("HTTP {status}: {detail}"),
            None,
            false,
        ),
        ScorerWireOutcome::Transport(detail) => {
            (BatchChunkOutcome::TransportOrTransient, detail, None, false)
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

fn handle_wire_outcome(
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
    if let Some(retry_after_raw) = http_429 {
        record_immediate_429(deps, req, lease, retry_after_raw.as_deref())?;
        phase.embargoed = true;
    }
    if halt {
        phase.halted = true;
    }
    phase.note_detail(detail);
    phase.outcomes.push(kind);
    Ok(())
}

fn dispatch_slice(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    mode: PhaseMode,
    group_id: u32,
    items: &[ScoredCandidateItem],
    allow_auth: bool,
) -> ScorerWireOutcome {
    match mode {
        PhaseMode::Noul => deps.scorer.score_noul_chunk(&NoulChunkRequest {
            endpoint: req.endpoint.clone(),
            state: req.rendered_state.to_string(),
            candidates: items.to_vec(),
            wire_body: encode_noul_wire_body(req.endpoint.model_pin(), req.rendered_state, items),
            deadline_ms: req.deadline_ms,
            allow_auth,
        }),
        PhaseMode::Choice => deps.scorer.score_choice_group(&ChoiceGroupRequest {
            endpoint: req.endpoint.clone(),
            state: req.rendered_state.to_string(),
            group_id,
            candidates: items.to_vec(),
            wire_body: encode_choice_wire_body(req.endpoint.model_pin(), req.rendered_state, items),
            deadline_ms: req.deadline_ms,
            allow_auth,
        }),
    }
}

pub(super) fn run_phase(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    mode: PhaseMode,
) -> Result<PhaseState, BatchRunError> {
    let chunk_size = match mode {
        PhaseMode::Noul => NOUL_CHUNK_SIZE,
        PhaseMode::Choice => CHOICE_GROUP_SIZE,
    };
    let mut phase = PhaseState::new();
    for (idx, slice) in req.candidates.chunks(chunk_size).enumerate() {
        if phase.halted || phase.embargoed {
            break;
        }
        let allow_auth = check_reauthorized_policy(deps, req)?;
        admit_one_post(deps, req, lease)?;
        phase.posts_sent += 1;
        let group_id = u32::try_from(idx).unwrap_or(u32::MAX);
        let wire = dispatch_slice(deps, req, mode, group_id, slice, allow_auth);
        handle_wire_outcome(deps, req, lease, &mut phase, wire)?;
    }
    Ok(phase)
}

pub(super) fn finalize_breaker(
    deps: &ScoringDeps<'_>,
    endpoint_key: &str,
    breaker_params: BreakerParams,
    lease: &ActiveLease,
    outcome: CompletionOutcome,
) -> Result<(), BatchRunError> {
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    match deps
        .store
        .finalize_breaker_outcome(&BreakerFinalizeRequest {
            endpoint_key: endpoint_key.to_string(),
            params: breaker_params,
            fence: BreakerFence {
                owner: lease.owner.clone(),
                epoch: lease.epoch,
            },
            outcome,
            now_ms: now_i64,
        })
        .map_err(BatchRunError::StoreError)?
    {
        FenceResult::Accepted(_) => Ok(()),
        FenceResult::StaleFence => Err(BatchRunError::StaleFence),
    }
}

pub(super) fn should_finalize_after_429(red: BatchReduction) -> bool {
    matches!(red, BatchReduction::Auth | BatchReduction::PolicyDenied)
}
