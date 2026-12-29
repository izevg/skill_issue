//! Per-phase chunk/group execution, transactional permit debit, and fenced 429/auth handling.

use std::collections::BTreeMap;

use skill_issue_domain::breaker::{
    BatchChunkOutcome, BreakerParams, CompletionOutcome, parse_retry_after,
};
use skill_issue_domain::governor::{
    AbstractCacheKey, CachedObservation, CommittedPermit, GrantRequest, SkipReason,
};

use super::key_builder::{
    CHOICE_GROUP_SIZE, NOUL_CHUNK_SIZE, encode_choice_wire_body, encode_noul_wire_body,
};
use super::pipeline::{BatchRequest, BatchRunError, ScoringDeps, authorize_batch};
use crate::ports::{
    BreakerFence, BreakerFinalizeRequest, ChoiceGroupRequest, DebounceMark, FenceResult,
    NoulChunkRequest, PermitAdmission, PostDebitRequest, ScoredCandidateItem, ScorerPhaseDriver,
    ScorerPost, ScorerWireOutcome,
};

pub(super) struct ActiveLease {
    pub(super) fence: BreakerFence,
    pub(super) last_permit: Option<CommittedPermit>,
    pub(super) retry_until_ms: i64,
}

pub(super) struct PhaseState {
    pub(super) posts_sent: u32,
    pub(super) embargoed: bool,
    pub(super) halted: bool,
    pub(super) outcomes: Vec<BatchChunkOutcome>,
    pub(super) observations: Vec<CachedObservation>,
    pub(super) detail: Option<(u8, String)>,
}

impl PhaseState {
    fn new() -> Self {
        Self {
            posts_sent: 0,
            embargoed: false,
            halted: false,
            outcomes: Vec::new(),
            observations: Vec::new(),
            detail: None,
        }
    }

    fn note_detail(&mut self, kind: BatchChunkOutcome, embargo: bool, msg: String) {
        let rank = match kind {
            BatchChunkOutcome::PolicyDenied => 0,
            BatchChunkOutcome::Auth => 1,
            BatchChunkOutcome::TransportOrTransient if embargo => 2,
            BatchChunkOutcome::TransportOrTransient => 3,
            BatchChunkOutcome::Unsupported => 4,
            BatchChunkOutcome::BadChunk | BatchChunkOutcome::Valid => 5,
        };
        if self.detail.as_ref().is_none_or(|(old, _)| rank < *old) {
            self.detail = Some((rank, msg));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PhaseMode {
    Noul,
    Choice,
}

fn admit_one_post(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &ActiveLease,
    required_posts: u64,
    first_key: Option<&AbstractCacheKey>,
) -> Result<CommittedPermit, BatchRunError> {
    let now_ms = deps.clock.now_ms();
    let retry_until_ms = u64::try_from(lease.retry_until_ms.max(0)).unwrap_or(0);
    let debounce = req.debounce_session.zip(first_key).map(|(session, key)| {
        (
            session.clone(),
            DebounceMark {
                generation: session.generation,
                batch_identity: key.clone(),
                admitted_ms: now_ms,
            },
        )
    });
    let debit_req = PostDebitRequest {
        endpoint_key: req.endpoint.canonical_identity().to_string(),
        grant: GrantRequest {
            scope: req.scope.clone(),
            now_ms,
            retry_until_ms,
            breaker_allowed: true,
            deadline_ms: lease.fence.deadline(req.deadline_ms),
            durable_available: true,
            config: *req.invocation,
        },
        fence: lease.fence.clone(),
        required_posts,
        debounce,
    };
    match deps
        .store
        .admit_and_consume_post_permit(&debit_req)
        .map_err(BatchRunError::StoreError)?
    {
        PermitAdmission::Admitted(permit) => Ok(permit),
        PermitAdmission::AuthOrigin => Err(BatchRunError::AuthFailed(
            "auth-origin breaker denial".into(),
        )),
        PermitAdmission::TransportOrigin => Err(BatchRunError::Skipped(SkipReason::BreakerDenied)),
        PermitAdmission::Denied(SkipReason::BreakerDenied) => Err(BatchRunError::StaleFence),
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
            fence: lease.fence.clone(),
            permit: lease.last_permit.clone(),
            outcome: CompletionOutcome::Http429 {
                retry_after_ms: delta,
            },
            now_ms: now_i64,
        })
        .map_err(BatchRunError::StoreError)?;
    match res {
        FenceResult::Accepted(updated) => {
            lease.fence = BreakerFence::capture(&updated);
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
    let embargo = http_429.is_some();
    if let Some(retry_after_raw) = http_429.filter(|_| !phase.embargoed) {
        record_immediate_429(deps, req, lease, retry_after_raw.as_deref())?;
        phase.embargoed = true;
    }
    phase.halted |= halt;
    phase.note_detail(kind, embargo, detail);
    phase.outcomes.push(kind);
    Ok(())
}

fn build_post(
    req: &BatchRequest<'_>,
    mode: PhaseMode,
    group_id: u32,
    items: &[ScoredCandidateItem],
    admission: (&ActiveLease, CommittedPermit),
) -> ScorerPost {
    let (lease, permit) = admission;
    match mode {
        PhaseMode::Noul => ScorerPost::Noul(NoulChunkRequest {
            endpoint: req.endpoint.clone(),
            state: req.rendered_state.to_string(),
            candidates: items.to_vec(),
            wire_body: encode_noul_wire_body(req.endpoint.model_pin(), req.rendered_state, items),
            deadline_ms: lease.fence.deadline(req.deadline_ms),
            allow_auth: req.privacy.allow_auth,
            permit,
            fence: lease.fence.clone(),
        }),
        PhaseMode::Choice => ScorerPost::Choice(ChoiceGroupRequest {
            endpoint: req.endpoint.clone(),
            state: req.rendered_state.to_string(),
            group_id,
            candidates: items.to_vec(),
            wire_body: encode_choice_wire_body(req.endpoint.model_pin(), req.rendered_state, items),
            deadline_ms: lease.fence.deadline(req.deadline_ms),
            allow_auth: req.privacy.allow_auth,
            permit,
            fence: lease.fence.clone(),
        }),
    }
}

struct PhaseDriver<'a, 'b> {
    deps: &'a ScoringDeps<'b>,
    req: &'a BatchRequest<'b>,
    lease: &'a mut ActiveLease,
    mode: PhaseMode,
    first_key: Option<&'a AbstractCacheKey>,
    chunk_size: usize,
    parallelism: usize,
    phase: PhaseState,
    outstanding: BTreeMap<u64, CommittedPermit>,
    error: Option<BatchRunError>,
}

impl PhaseDriver<'_, '_> {
    fn start_next(&mut self) -> Result<Option<ScorerPost>, BatchRunError> {
        let idx = self.phase.posts_sent as usize;
        let Some(items) = self.req.candidates.chunks(self.chunk_size).nth(idx) else {
            return Ok(None);
        };
        authorize_batch(self.deps, self.req, Some(&self.lease.fence))?;
        let required = if idx == 0 {
            self.req.candidates.len().div_ceil(self.chunk_size) as u64
        } else {
            1
        };
        let permit = admit_one_post(
            self.deps,
            self.req,
            self.lease,
            required,
            self.first_key.filter(|_| idx == 0),
        )?;
        self.outstanding.insert(permit.id, permit.clone());
        self.phase.posts_sent += 1;
        let group = u32::try_from(idx).unwrap_or(u32::MAX);
        Ok(Some(build_post(
            self.req,
            self.mode,
            group,
            items,
            (self.lease, permit),
        )))
    }
}

impl ScorerPhaseDriver for PhaseDriver<'_, '_> {
    fn next_post(&mut self) -> Option<ScorerPost> {
        if self.error.is_some() || self.phase.halted || self.outstanding.len() >= self.parallelism {
            return None;
        }
        match self.start_next() {
            Ok(post) => post,
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    fn observe(&mut self, permit_id: u64, wire: ScorerWireOutcome) {
        let Some(permit) = self.outstanding.remove(&permit_id) else {
            self.error = Some(BatchRunError::BadResponse(
                "unmatched scorer completion".into(),
            ));
            return;
        };
        self.lease.last_permit = Some(permit);
        if let Err(error) =
            handle_wire_outcome(self.deps, self.req, self.lease, &mut self.phase, wire)
        {
            self.error = Some(error);
        }
    }
}

pub(super) fn run_phase(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    lease: &mut ActiveLease,
    mode: PhaseMode,
    first_key: Option<&AbstractCacheKey>,
) -> Result<PhaseState, BatchRunError> {
    let chunk_size = match mode {
        PhaseMode::Noul => NOUL_CHUNK_SIZE,
        PhaseMode::Choice => CHOICE_GROUP_SIZE,
    };
    let parallelism = if lease.fence.owner.is_some() { 1 } else { 2 };
    let mut driver = PhaseDriver {
        deps,
        req,
        lease,
        mode,
        first_key,
        chunk_size,
        parallelism,
        phase: PhaseState::new(),
        outstanding: BTreeMap::new(),
        error: None,
    };
    deps.scorer.drive_phase(&mut driver, parallelism);
    if !driver.outstanding.is_empty() {
        return Err(BatchRunError::BadResponse(
            "scorer returned before draining started requests".into(),
        ));
    }
    if let Some(error) = driver.error {
        let has_fatal_reply = driver.phase.halted && driver.phase.detail.is_some();
        if !has_fatal_reply
            || matches!(
                error,
                BatchRunError::StaleFence | BatchRunError::StoreError(_)
            )
        {
            return Err(error);
        }
    }
    Ok(driver.phase)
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
            fence: lease.fence.clone(),
            permit: lease.last_permit.clone(),
            outcome,
            now_ms: now_i64,
        })
        .map_err(BatchRunError::StoreError)?
    {
        FenceResult::Accepted(_) => Ok(()),
        FenceResult::StaleFence => Err(BatchRunError::StaleFence),
    }
}
