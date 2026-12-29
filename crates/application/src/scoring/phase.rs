//! Per-phase chunk/group execution, permit debiting, and immediate HTTP 429 embargo.

use skill_issue_domain::breaker::{
    BatchChunkOutcome, BreakerMode, BreakerState, CompletionOutcome, allow_request,
    complete_fenced, parse_retry_after,
};
use skill_issue_domain::governor::{
    CachedObservation, DebitLedger, GrantRequest, OperationScope, PostLimit, SkipReason,
};

use super::key_builder::{CHOICE_GROUP_SIZE, NOUL_CHUNK_SIZE};
use super::pipeline::{BatchRequest, BatchRunError, ScoringDeps};
use crate::ports::{ChoiceGroupRequest, NoulChunkRequest, ScoredCandidateItem, ScorerWireOutcome};

pub(super) struct ActiveLease {
    pub(super) owner: Option<String>,
    pub(super) epoch: u64,
    pub(super) breaker: BreakerState,
}

pub(super) struct PhaseState {
    pub(super) posts_sent: u32,
    pub(super) embargoed: bool,
    pub(super) outcomes: Vec<BatchChunkOutcome>,
    pub(super) observations: Vec<CachedObservation>,
    pub(super) first_detail: Option<String>,
}

impl PhaseState {
    pub(super) fn new() -> Self {
        Self {
            posts_sent: 0,
            embargoed: false,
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

fn phase_has_room(
    ledger: &DebitLedger,
    req: &BatchRequest<'_>,
    needed_posts: usize,
    now_ms: u64,
) -> bool {
    let used = ledger.usage_at(&req.scope, now_ms);
    let need = u64::try_from(needed_posts).unwrap_or(u64::MAX);
    let turn_room = match req.invocation.max_posts_per_turn {
        PostLimit::Unlimited => true,
        PostLimit::AtMost(cap) => used.turn_or_op.saturating_add(need) <= u64::from(cap.get()),
    };
    let minute_room = match req.invocation.max_posts_per_minute {
        PostLimit::Unlimited => true,
        PostLimit::AtMost(cap) => used.minute.saturating_add(need) <= u64::from(cap.get()),
    };
    let unbound = matches!(
        req.scope,
        OperationScope::UnboundSearch { .. } | OperationScope::DoctorProbe { .. }
    );
    let session_room = unbound
        || match req.invocation.max_posts_per_session {
            PostLimit::Unlimited => true,
            PostLimit::AtMost(cap) => used.session.saturating_add(need) <= u64::from(cap.get()),
        };
    turn_room && minute_room && session_room
}

fn charge_one_post(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    breaker: &BreakerState,
) -> Result<(), BatchRunError> {
    let now_ms = deps.clock.now_ms();
    let retry_until_ms = u64::try_from(breaker.retry_until_ms.max(0)).unwrap_or(0);
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let grant_req = GrantRequest {
        scope: req.scope.clone(),
        now_ms,
        retry_until_ms,
        breaker_allowed: true,
        deadline_ms: req.deadline_ms,
        durable_available: true,
        config: *req.invocation,
    };
    let ledger = deps
        .store
        .load_ledger()
        .map_err(BatchRunError::StoreError)?;
    let (granted, permit) = ledger
        .grant_permit(&grant_req)
        .map_err(BatchRunError::Skipped)?;
    if !matches!(breaker.mode, BreakerMode::HalfOpen(_)) && !allow_request(breaker, now_i64) {
        return Err(BatchRunError::Skipped(SkipReason::BreakerDenied));
    }
    deps.store
        .save_ledger(&granted)
        .map_err(BatchRunError::StoreError)?;
    let (consumed, _) = granted
        .consume_permit(permit.id)
        .ok_or(BatchRunError::Skipped(SkipReason::Budget))?;
    deps.store
        .save_ledger(&consumed)
        .map_err(BatchRunError::StoreError)
}

fn record_immediate_429(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    retry_after_raw: Option<&str>,
) {
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    let delta =
        retry_after_raw.map(|h| parse_retry_after(h, now_i64, req.breaker_params.cooldown_ms).0);
    let outcome = CompletionOutcome::Http429 {
        retry_after_ms: delta,
    };
    if let Some(updated) = complete_fenced(
        &lease.breaker,
        req.breaker_params,
        lease.owner.as_deref(),
        lease.epoch,
        outcome,
        now_i64,
    ) && deps
        .store
        .save_breaker(&req.endpoint.canonical_identity(), &updated)
        .is_ok()
    {
        lease.breaker = updated;
    }
}

fn classify_error_wire(
    outcome: ScorerWireOutcome,
) -> (BatchChunkOutcome, String, Option<Option<String>>) {
    match outcome {
        ScorerWireOutcome::Http429 { retry_after_raw } => (
            BatchChunkOutcome::TransportOrTransient,
            "HTTP 429 rate limited".into(),
            Some(retry_after_raw),
        ),
        ScorerWireOutcome::AuthError { status, detail } => (
            BatchChunkOutcome::Auth,
            format!("HTTP {status}: {detail}"),
            None,
        ),
        ScorerWireOutcome::Unsupported { status, detail } => (
            BatchChunkOutcome::Unsupported,
            format!("HTTP {status}: {detail}"),
            None,
        ),
        ScorerWireOutcome::TransportPolicyDenied(detail) => {
            (BatchChunkOutcome::PolicyDenied, detail, None)
        }
        ScorerWireOutcome::Timeout => (
            BatchChunkOutcome::TransportOrTransient,
            "scorer timeout".into(),
            None,
        ),
        ScorerWireOutcome::Http5xx { status, detail } => (
            BatchChunkOutcome::TransportOrTransient,
            format!("HTTP {status}: {detail}"),
            None,
        ),
        ScorerWireOutcome::Transport(detail) => {
            (BatchChunkOutcome::TransportOrTransient, detail, None)
        }
        ScorerWireOutcome::ParseError(detail) => (BatchChunkOutcome::BadChunk, detail, None),
        ScorerWireOutcome::Scores(_) => (
            BatchChunkOutcome::BadChunk,
            "empty usable score map".into(),
            None,
        ),
    }
}

fn handle_wire_outcome(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    phase: &mut PhaseState,
    outcome: ScorerWireOutcome,
) {
    let (kind, detail, http_429) = match outcome {
        ScorerWireOutcome::Scores(chunk) if !chunk.observations.is_empty() => {
            phase.observations.extend(chunk.observations);
            phase.outcomes.push(BatchChunkOutcome::Valid);
            return;
        }
        other => classify_error_wire(other),
    };
    if let Some(retry_after_raw) = http_429 {
        record_immediate_429(deps, req, lease, retry_after_raw.as_deref());
        phase.embargoed = true;
    }
    phase.note_detail(detail);
    phase.outcomes.push(kind);
}

fn dispatch_slice(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    mode: PhaseMode,
    group_id: u32,
    items: &[ScoredCandidateItem],
) -> ScorerWireOutcome {
    match mode {
        PhaseMode::Noul => deps.scorer.score_noul_chunk(&NoulChunkRequest {
            endpoint: req.endpoint.clone(),
            state: req.rendered_state.to_string(),
            candidates: items.to_vec(),
            deadline_ms: req.deadline_ms,
            allow_auth: req.privacy.allow_auth,
        }),
        PhaseMode::Choice => deps.scorer.score_choice_group(&ChoiceGroupRequest {
            endpoint: req.endpoint.clone(),
            state: req.rendered_state.to_string(),
            group_id,
            candidates: items.to_vec(),
            deadline_ms: req.deadline_ms,
            allow_auth: req.privacy.allow_auth,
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
    let slices: Vec<&[ScoredCandidateItem]> = req.candidates.chunks(chunk_size).collect();
    let ledger = deps
        .store
        .load_ledger()
        .map_err(BatchRunError::StoreError)?;
    if !phase_has_room(&ledger, req, slices.len(), deps.clock.now_ms()) {
        return Err(BatchRunError::Skipped(SkipReason::Budget));
    }
    let mut phase = PhaseState::new();
    for (idx, slice) in slices.iter().enumerate() {
        if phase.embargoed {
            break;
        }
        charge_one_post(deps, req, &lease.breaker)?;
        phase.posts_sent += 1;
        let group_id = u32::try_from(idx).unwrap_or(u32::MAX);
        let wire = dispatch_slice(deps, req, mode, group_id, slice);
        handle_wire_outcome(deps, req, lease, &mut phase, wire);
    }
    Ok(phase)
}

pub(super) fn finalize_breaker(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &ActiveLease,
    outcome: CompletionOutcome,
    already_saved_429: bool,
) {
    if already_saved_429 {
        return;
    }
    let now_i64 = i64::try_from(deps.clock.now_ms()).unwrap_or(i64::MAX);
    if let Some(updated) = complete_fenced(
        &lease.breaker,
        req.breaker_params,
        lease.owner.as_deref(),
        lease.epoch,
        outcome,
        now_i64,
    ) {
        match deps
            .store
            .save_breaker(&req.endpoint.canonical_identity(), &updated)
        {
            Ok(()) => {}
            Err(_err) => {
                // Best-effort breaker update: next request reloads durable state.
            }
        }
    }
}
