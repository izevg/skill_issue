//! Per-phase chunk/group execution, transactional permit debit, and fenced 429/auth handling.

use std::collections::BTreeMap;

use skill_issue_domain::breaker::{BatchChunkOutcome, BreakerParams, CompletionOutcome};
use skill_issue_domain::governor::{
    AbstractCacheKey, CachedObservation, CommittedPermit, GrantRequest, SkipReason,
};

use super::key_builder::{
    CHOICE_GROUP_SIZE, NOUL_CHUNK_SIZE, encode_choice_wire_body, encode_noul_wire_body,
};
use super::observe_telemetry;
use super::pipeline::{BatchRequest, BatchRunError, ScoringDeps, authorize_batch};
use crate::ports::{
    BreakerFence, BreakerFinalizeRequest, ChoiceGroupRequest, DebounceMark, FenceResult,
    NoulChunkRequest, PermitAdmission, PostDebitRequest, RuntimeTelemetry, ScoredCandidateItem,
    ScorerPhaseDriver, ScorerPost, ScorerWireOutcome,
};

mod replies;
use replies::handle_wire_outcome;

pub(super) struct ActiveLease {
    pub(super) fence: BreakerFence,
    pub(super) last_permit: Option<CommittedPermit>,
    pub(super) embargo_permit: Option<CommittedPermit>,
    pub(super) auth_finalized: bool,
    pub(super) retry_until_ms: i64,
}

pub(super) struct PhaseState {
    pub(super) posts_sent: u32,
    pub(super) embargoed: bool,
    pub(super) halted: bool,
    pub(super) outcomes: Vec<BatchChunkOutcome>,
    pub(super) observations: Vec<CachedObservation>,
    pub(super) detail: Option<(u8, usize, String)>,
    pub(super) auth_permit: Option<CommittedPermit>,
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
            auth_permit: None,
        }
    }

    fn note_detail(
        &mut self,
        kind: BatchChunkOutcome,
        _embargo: bool,
        chunk_idx: usize,
        msg: String,
    ) {
        let rank = match kind {
            BatchChunkOutcome::PolicyDenied => 0,
            BatchChunkOutcome::Auth => 1,
            BatchChunkOutcome::TransportOrTransient => 2,
            BatchChunkOutcome::Unsupported => 3,
            BatchChunkOutcome::BadChunk | BatchChunkOutcome::Valid => 4,
        };
        if self
            .detail
            .as_ref()
            .is_none_or(|(old_rank, old_idx, _)| (rank, chunk_idx) < (*old_rank, *old_idx))
        {
            self.detail = Some((rank, chunk_idx, msg));
        }
    }

    fn reply_precedes(&self, error: &BatchRunError) -> bool {
        if !self.halted {
            return false;
        }
        let limit = match error {
            BatchRunError::StaleFence | BatchRunError::StoreError(_) => 0,
            BatchRunError::TransportPolicyDenied(_)
            | BatchRunError::Skipped(SkipReason::PreflightDenied) => 0,
            BatchRunError::AuthFailed(_) => 1,
            _ => u8::MAX,
        };
        self.detail
            .as_ref()
            .is_some_and(|(rank, _, _)| *rank < limit)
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
                batch_digest: deps.cache.batch_key_digest(key),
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
        session_fence: req.session_fence.clone(),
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
    outstanding: BTreeMap<u64, SentPost>,
    error: Option<BatchRunError>,
}

struct SentPost {
    index: usize,
    permit: CommittedPermit,
    started_ms: u64,
    tokens_est: u64,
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
        let group = u32::try_from(idx).unwrap_or(u32::MAX);
        let post = build_post(
            self.req,
            self.mode,
            group,
            items,
            (self.lease, permit.clone()),
        );
        self.outstanding.insert(
            permit.id,
            SentPost {
                index: idx,
                permit,
                started_ms: self.deps.clock.now_ms(),
                tokens_est: post.token_estimate(),
            },
        );
        self.phase.posts_sent += 1;
        Ok(Some(post))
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
        let Some(sent) = self.outstanding.remove(&permit_id) else {
            self.error = Some(BatchRunError::BadResponse(
                "unmatched scorer completion".into(),
            ));
            return;
        };
        self.lease.last_permit = Some(sent.permit);
        let called = !matches!(wire, ScorerWireOutcome::TransportPolicyDenied(_));
        let latency_ms = self.deps.clock.now_ms().saturating_sub(sent.started_ms);
        if let Err(error) = handle_wire_outcome(
            self.deps,
            self.req,
            self.lease,
            &mut self.phase,
            (self.mode, sent.index, wire),
        ) {
            self.error = Some(error);
        }
        if called {
            observe_telemetry(
                self.deps,
                self.req,
                RuntimeTelemetry::ScorerCall {
                    latency_ms,
                    tokens_est: sent.tokens_est,
                },
            );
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
    if let Some(error) = driver
        .error
        .filter(|error| !driver.phase.reply_precedes(error))
    {
        return Err(error);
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
            after_embargo: lease
                .embargo_permit
                .clone()
                .filter(|_| outcome == CompletionOutcome::Auth),
            paired_auth: None,
            outcome,
            now_ms: now_i64,
        })
        .map_err(BatchRunError::StoreError)?
    {
        FenceResult::Accepted(_) => Ok(()),
        FenceResult::StaleFence => Err(BatchRunError::StaleFence),
    }
}
