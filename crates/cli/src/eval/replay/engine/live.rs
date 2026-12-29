use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use serde_json::Value;
use skill_issue_adapters::{
    clock::SystemClock, sqlite_store::SqliteStore, systemone::SystemOneClient,
};
use skill_issue_application::{
    ApplicationError,
    admin::{eval::check_eval_budget_preflight, parity::Probability},
    ports::{
        BreakerFence, ChoiceGroupRequest, ClockPort, ConfigPort, DebitSessionFence,
        DoctorProbeRequest, NoulChunkRequest, PermitAdmission, PostDebitRequest,
        ScoredCandidateItem, ScorerWireOutcome, StateStorePort, SystemOneEndpointConfig,
        SystemOneScorerPort,
    },
};
use skill_issue_domain::governor::{
    CommittedPermit, GrantRequest, InvocationConfig, OperationScope, PostLimit, worst_case_posts,
};

use crate::{args::ReplayMode, output::Failure, runtime::Local};

use super::{
    super::{
        super::fixtures::array,
        assertions::{ARMS, enabled},
    },
    data::ReplayClock,
    stub::{ReplyScore, Trace},
};

pub(in crate::eval::replay) struct OnlineBudget {
    store: SqliteStore,
    run_id: String,
    endpoint: SystemOneEndpointConfig,
    invocation: InvocationConfig,
    timeout_ms: u64,
    allow_auth: bool,
    counter: AtomicU64,
}

impl OnlineBudget {
    pub fn preflight(local: &Local, rows: &[Value], mode: ReplayMode) -> Result<Self, Failure> {
        let global = local.config.load_global_config()?;
        let endpoint = local.config.load_endpoint_config()?;
        let privacy = local
            .config
            .load_endpoint_privacy(endpoint.canonical_identity())?;
        if !global.scorer_enabled {
            return Err(ApplicationError::ScorerUnavailable {
                reason: "scorer_disabled".into(),
                detail: "online eval requires scorer_enabled = true".into(),
            }
            .into());
        }
        let mut required_posts = 0_usize;
        for row in rows {
            validate_online_case(row)?;
            required_posts = required_posts.saturating_add(planned_case_posts(
                row,
                mode,
                global.shortlist_max,
                global.invocation.max_posts_per_turn,
            )?);
        }
        check_session_budget(global.invocation.max_posts_per_session, required_posts)?;
        let store = SqliteStore::open(&local.paths.state_db)?;
        Ok(Self {
            store,
            run_id: format!("eval:{}", crate::runtime::id()?),
            endpoint,
            invocation: global.invocation,
            timeout_ms: global
                .timeout_hook_ms
                .max(global.timeout_pull_ms)
                .max(1_000),
            allow_auth: privacy.allow_auth,
            counter: AtomicU64::new(1),
        })
    }

    pub fn admit_permit(&self) -> Result<CommittedPermit, ScorerWireOutcome> {
        let ep_key = self.endpoint.canonical_identity();
        let Ok(breaker) = self.store.load_breaker(ep_key) else {
            return Err(ScorerWireOutcome::TransportPolicyDenied(
                "online eval budget store unavailable".into(),
            ));
        };
        let now_ms = SystemClock.now_ms();
        let seq = self.counter.fetch_add(1, Ordering::Relaxed);
        let req = PostDebitRequest {
            endpoint_key: ep_key.to_owned(),
            grant: GrantRequest {
                scope: OperationScope::OnlineEval {
                    run_id: self.run_id.clone(),
                    case_id: format!("post-{seq}"),
                },
                now_ms,
                retry_until_ms: u64::try_from(breaker.retry_until_ms.max(0)).unwrap_or(0),
                breaker_allowed: true,
                deadline_ms: now_ms.saturating_add(self.timeout_ms),
                durable_available: true,
                config: self.invocation,
            },
            fence: BreakerFence::capture(&breaker),
            session_fence: DebitSessionFence::Unbound,
            required_posts: 1,
            debounce: None,
        };
        match self.store.admit_and_consume_post_permit(&req) {
            Ok(PermitAdmission::Admitted(permit)) => Ok(permit),
            Ok(PermitAdmission::AuthOrigin) => Err(ScorerWireOutcome::AuthError {
                status: 401,
                detail: "auth-origin breaker denial".into(),
            }),
            _ => Err(ScorerWireOutcome::TransportPolicyDenied(
                "invocation_budget".into(),
            )),
        }
    }
}

fn validate_online_case(row: &Value) -> Result<(), Failure> {
    let unsupported = row.get("concurrency_plan").is_some()
        || row["scorer_stub"]["mode"] == "parity_pair"
        || row["runtime_config"]["retrieval_fixture_boundary"].is_string()
        || array(row, "events")?.iter().any(|event| {
            matches!(
                event["type"].as_str(),
                Some("storage_fault" | "setup_action" | "repair_action")
            ) || event["payload"].get("input_request_body").is_some()
        });
    if unsupported {
        return Err(Failure::usage(
            "Online eval does not support offline-only fixture scenarios; pass --offline",
        ));
    }
    Ok(())
}

fn planned_case_posts(
    row: &Value,
    mode: ReplayMode,
    default_shortlist: usize,
    per_turn_cap: PostLimit,
) -> Result<usize, Failure> {
    let catalog_len = array(row, "skill_catalog")?.len();
    let shortlist = row["runtime_config"]["shortlist_m"]
        .as_u64()
        .map_or(default_shortlist, |value| {
            usize::try_from(value).unwrap_or(default_shortlist)
        })
        .min(catalog_len);
    let turns = array(row, "events")?
        .iter()
        .filter(|event| event["type"] == "hook_event")
        .count();
    let mut total = 0_usize;
    for arm in ARMS.into_iter().filter(|arm| enabled(row, mode, arm)) {
        let candidates = if matches!(arm, "E3" | "E5") {
            shortlist
        } else {
            catalog_len
        };
        if turns > 0 && candidates > 0 {
            check_eval_budget_preflight(per_turn_cap, 1, candidates)?;
            total = total.saturating_add(turns.saturating_mul(worst_case_posts(candidates)));
        }
    }
    Ok(total)
}

fn check_session_budget(cap: PostLimit, required: usize) -> Result<(), Failure> {
    if let PostLimit::AtMost(limit) = cap
        && required > usize::try_from(limit.get()).unwrap_or(usize::MAX)
    {
        return Err(ApplicationError::ScorerUnavailable {
            reason: "invocation_budget".into(),
            detail: format!(
                "online eval requires up to {required} POSTs but the effective cap is {}",
                limit.get()
            ),
        }
        .into());
    }
    Ok(())
}

pub(super) struct LiveScorer {
    client: SystemOneClient,
    clock: Arc<ReplayClock>,
    budget: Arc<OnlineBudget>,
    trace: RefCell<Trace>,
}

impl LiveScorer {
    pub fn new(clock: Arc<ReplayClock>, budget: Arc<OnlineBudget>) -> Self {
        Self {
            client: SystemOneClient,
            clock,
            budget,
            trace: RefCell::new(Trace::default()),
        }
    }

    pub fn begin(&self) {
        self.trace.replace(Trace::default());
    }

    pub fn trace(&self) -> Trace {
        self.trace.take()
    }

    pub fn send(
        &self,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        group: u32,
        body: &str,
    ) -> ScorerWireOutcome {
        let permit = match self.budget.admit_permit() {
            Ok(permit) => permit,
            Err(denied) => return denied,
        };
        let deadline_ms = self.clock.now_ms().saturating_add(self.budget.timeout_ms);
        let fence = BreakerFence {
            owner: None,
            epoch: 0,
            lease_until_ms: None,
        };
        let endpoint = self.budget.endpoint.clone();
        let allow_auth = self.budget.allow_auth;
        if kind == "choice" {
            let req = ChoiceGroupRequest {
                endpoint,
                group_id: group,
                state: String::new(),
                wire_body: body.to_owned(),
                candidates: candidates.to_vec(),
                deadline_ms,
                permit,
                fence,
                allow_auth,
            };
            self.dispatch_choice(&req, false)
        } else {
            let req = NoulChunkRequest {
                endpoint,
                state: String::new(),
                wire_body: body.to_owned(),
                candidates: candidates.to_vec(),
                deadline_ms,
                permit,
                fence,
                allow_auth,
            };
            self.dispatch_noul(&req, false)
        }
    }

    fn live_deadline(&self, logical_deadline_ms: u64) -> u64 {
        let logical_now = self.clock.now_ms();
        let remaining = logical_deadline_ms
            .saturating_sub(logical_now)
            .min(self.budget.timeout_ms);
        if remaining == 0 {
            return 0;
        }
        SystemClock.now_ms().saturating_add(remaining)
    }

    fn dispatch_wire(
        &self,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        body: &str,
        logical_deadline_ms: u64,
        debit_shared: bool,
        send: impl FnOnce(Option<CommittedPermit>, u64) -> ScorerWireOutcome,
    ) -> ScorerWireOutcome {
        let permit = if debit_shared {
            match self.budget.admit_permit() {
                Ok(permit) => Some(permit),
                Err(denied) => return denied,
            }
        } else {
            None
        };
        let deadline = self.live_deadline(logical_deadline_ms);
        let started = Instant::now();
        let outcome = send(permit, deadline);
        self.record(
            kind,
            candidates,
            body,
            &outcome,
            started.elapsed().as_secs_f64() * 1_000.0,
        );
        outcome
    }

    fn dispatch_noul(&self, req: &NoulChunkRequest, debit_shared: bool) -> ScorerWireOutcome {
        self.dispatch_wire(
            "noul",
            &req.candidates,
            &req.wire_body,
            req.deadline_ms,
            debit_shared,
            |permit, deadline| {
                let mut live = req.clone();
                if let Some(permit) = permit {
                    live.permit = permit;
                }
                live.deadline_ms = deadline;
                self.client.score_noul_chunk(&live)
            },
        )
    }

    fn dispatch_choice(&self, req: &ChoiceGroupRequest, debit_shared: bool) -> ScorerWireOutcome {
        self.dispatch_wire(
            "choice",
            &req.candidates,
            &req.wire_body,
            req.deadline_ms,
            debit_shared,
            |permit, deadline| {
                let mut live = req.clone();
                if let Some(permit) = permit {
                    live.permit = permit;
                }
                live.deadline_ms = deadline;
                self.client.score_choice_group(&live)
            },
        )
    }

    fn record(
        &self,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        body: &str,
        outcome: &ScorerWireOutcome,
        elapsed_ms: f64,
    ) {
        if matches!(outcome, ScorerWireOutcome::TransportPolicyDenied(_)) {
            return;
        }
        let mut trace = self.trace.borrow_mut();
        trace.chunks.push(
            candidates
                .iter()
                .map(|item| item.skill_id.clone())
                .collect(),
        );
        trace.request_bodies.push(body.to_owned());
        trace.tokens += body.len().div_ceil(4);
        trace.latency += elapsed_ms;
        trace.calls.push(call_label(kind, outcome));
        if let ScorerWireOutcome::Scores(chunk) = outcome {
            record_scores(&mut trace, candidates, &chunk.observations);
        }
    }
}

fn call_label(kind: &str, outcome: &ScorerWireOutcome) -> String {
    match outcome {
        ScorerWireOutcome::Scores(_) => format!("{kind}_200"),
        ScorerWireOutcome::Http5xx { status, .. }
        | ScorerWireOutcome::Unsupported { status, .. }
        | ScorerWireOutcome::AuthError { status, .. } => format!("{kind}_{status}"),
        ScorerWireOutcome::Http429 { .. } => format!("{kind}_429"),
        ScorerWireOutcome::Timeout | ScorerWireOutcome::Transport(_) => format!("{kind}_transport"),
        ScorerWireOutcome::ParseError(_) => format!("{kind}_parse"),
        ScorerWireOutcome::TransportPolicyDenied(_) => format!("{kind}_denied"),
    }
}

fn record_scores(
    trace: &mut Trace,
    candidates: &[ScoredCandidateItem],
    observations: &[skill_issue_domain::governor::CachedObservation],
) {
    for obs in observations {
        let Some(cand) = candidates.iter().find(|item| item.handle == obs.handle) else {
            continue;
        };
        let raw = Probability::from_bps(obs.score_bps);
        let none = obs.none_bps.map(Probability::from_bps);
        trace
            .scores
            .insert(cand.skill_id.clone(), ReplyScore { raw, none });
    }
}

impl SystemOneScorerPort for LiveScorer {
    fn score_noul_chunk(&self, req: &NoulChunkRequest) -> ScorerWireOutcome {
        self.dispatch_noul(req, true)
    }

    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        self.dispatch_choice(req, true)
    }

    fn probe_endpoint(&self, req: &DoctorProbeRequest) -> ScorerWireOutcome {
        let mut live = req.clone();
        live.deadline_ms = self.live_deadline(req.deadline_ms);
        self.client.probe_endpoint(&live)
    }
}
