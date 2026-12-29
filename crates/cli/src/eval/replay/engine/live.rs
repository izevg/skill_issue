use std::{
    cell::{Cell, RefCell},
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
        ChoiceGroupRequest, ClockPort, ConfigPort, DoctorProbeRequest, GlobalConfig,
        NoulChunkRequest, ScoredCandidateItem, ScorerWireOutcome, SystemOneEndpointConfig,
        SystemOneScorerPort, TransportDenial,
    },
    scoring::{BatchRunError, load_scoped_config, pipeline::EndpointGate},
};
use skill_issue_domain::governor::{OperationScope, PostLimit, SkipReason, worst_case_posts};

use crate::{
    args::ReplayMode,
    output::Failure,
    runtime::{Local, current_project},
};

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
    effective: GlobalConfig,
    timeout_ms: u64,
    allow_auth: bool,
    counter: AtomicU64,
}

impl OnlineBudget {
    pub fn preflight(local: &Local, rows: &[Value], mode: ReplayMode) -> Result<Self, Failure> {
        let project = current_project()?;
        let effective = load_scoped_config(&local.config, &project.to_string_lossy())?;
        let endpoint = local.config.load_endpoint_config()?;
        let privacy = local
            .config
            .load_endpoint_privacy(endpoint.canonical_identity())?;
        if !effective.scorer_enabled {
            return Err(ApplicationError::ScorerUnavailable {
                reason: "scorer_disabled".into(),
                detail: "online eval requires scorer_enabled = true".into(),
            }
            .into());
        }
        check_session_budget(&effective, rows, mode)?;
        let store = SqliteStore::open(&local.paths.state_db)?;
        Ok(Self {
            store,
            run_id: format!("eval:{}", crate::runtime::id()?),
            endpoint,
            timeout_ms: effective
                .timeout_hook_ms
                .max(effective.timeout_pull_ms)
                .max(1_000),
            effective,
            allow_auth: privacy.allow_auth,
            counter: AtomicU64::new(1),
        })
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

pub(super) fn skip_reason(reason: SkipReason) -> Result<Option<&'static str>, Failure> {
    Ok(match reason {
        SkipReason::Budget => {
            return Err(ApplicationError::ScorerUnavailable {
                reason: "invocation_budget".into(),
                detail: "Online evaluation exhausted its POST allowance".into(),
            }
            .into());
        }
        SkipReason::AuthFailed => Some("auth"),
        SkipReason::RetryAfter => Some("rate_limited"),
        SkipReason::BreakerDenied => Some("breaker_open"),
        SkipReason::DeadlineExpired => Some("timeout"),
        SkipReason::DurableUnavailable => Some("store_unavailable"),
        SkipReason::PreflightDenied => Some("preflight_denied"),
        _ => None,
    })
}

fn check_session_budget(
    effective: &GlobalConfig,
    rows: &[Value],
    mode: ReplayMode,
) -> Result<(), Failure> {
    let mut required = 0_usize;
    for row in rows {
        validate_online_case(row)?;
        required = required.saturating_add(planned_case_posts(
            row,
            mode,
            effective.shortlist_max,
            effective.invocation.max_posts_per_turn,
        )?);
    }
    if let PostLimit::AtMost(limit) = effective.invocation.max_posts_per_session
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
    turn: Cell<u64>,
}

impl LiveScorer {
    pub fn new(clock: Arc<ReplayClock>, budget: Arc<OnlineBudget>) -> Self {
        Self {
            client: SystemOneClient,
            clock,
            budget,
            trace: RefCell::new(Trace::default()),
            turn: Cell::new(0),
        }
    }

    pub fn begin(&self) {
        self.trace.replace(Trace::default());
        self.turn
            .set(self.budget.counter.fetch_add(1, Ordering::Relaxed));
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
        self.dispatch(kind, candidates, group, body, self.budget.timeout_ms)
    }

    fn remaining(&self, logical_deadline_ms: u64) -> u64 {
        logical_deadline_ms
            .saturating_sub(self.clock.now_ms())
            .min(self.budget.timeout_ms)
    }

    fn dispatch(
        &self,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        group: u32,
        body: &str,
        remaining: u64,
    ) -> ScorerWireOutcome {
        let budget = &self.budget;
        if let Err(denied) = SystemOneClient::check_transport(&budget.endpoint) {
            return denied;
        }
        let gate = EndpointGate {
            store: &budget.store,
            clock: &SystemClock,
            endpoint_key: budget.endpoint.canonical_identity(),
            params: budget.effective.breaker,
        };
        let scope = OperationScope::OnlineEval {
            run_id: budget.run_id.clone(),
            case_id: format!("turn-{}", self.turn.get()),
        };
        let result = gate.send(
            scope,
            &budget.effective.invocation,
            remaining,
            |permit, fence, deadline_ms| {
                let endpoint = budget.endpoint.clone();
                let candidates_owned = candidates.to_vec();
                let wire_body = body.to_owned();
                let allow_auth = budget.allow_auth;
                let started = Instant::now();
                let wire = if kind == "choice" {
                    self.client.score_choice_group(&ChoiceGroupRequest {
                        endpoint,
                        group_id: group,
                        state: String::new(),
                        wire_body,
                        candidates: candidates_owned,
                        deadline_ms,
                        permit,
                        fence,
                        allow_auth,
                    })
                } else {
                    self.client.score_noul_chunk(&NoulChunkRequest {
                        endpoint,
                        state: String::new(),
                        wire_body,
                        candidates: candidates_owned,
                        deadline_ms,
                        permit,
                        fence,
                        allow_auth,
                    })
                };
                self.record(
                    kind,
                    candidates,
                    body,
                    &wire,
                    started.elapsed().as_secs_f64() * 1_000.0,
                );
                wire
            },
        );
        if let Ok(ScorerWireOutcome::Scores(chunk)) = &result {
            record_scores(
                &mut self.trace.borrow_mut(),
                candidates,
                &chunk.observations,
            );
        }
        result.unwrap_or_else(gate_denied)
    }

    fn record(
        &self,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        body: &str,
        outcome: &ScorerWireOutcome,
        elapsed_ms: f64,
    ) {
        if !outcome.attempted() {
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
    }
}

fn gate_denied(error: BatchRunError) -> ScorerWireOutcome {
    ScorerWireOutcome::Skipped(match error {
        BatchRunError::Skipped(reason) => reason,
        BatchRunError::AuthFailed(_) => SkipReason::AuthFailed,
        BatchRunError::StaleFence => SkipReason::BreakerDenied,
        error => {
            eprintln!("Online eval admission or completion failed: {error:?}");
            SkipReason::DurableUnavailable
        }
    })
}

fn call_label(kind: &str, outcome: &ScorerWireOutcome) -> String {
    match outcome {
        ScorerWireOutcome::Scores(_) => format!("{kind}_200"),
        ScorerWireOutcome::TransportPolicyDenied(TransportDenial::Redirect(status))
        | ScorerWireOutcome::Http5xx { status, .. }
        | ScorerWireOutcome::Unsupported { status, .. }
        | ScorerWireOutcome::AuthError { status, .. } => format!("{kind}_{status}"),
        ScorerWireOutcome::Http429 { .. } => format!("{kind}_429"),
        ScorerWireOutcome::Timeout | ScorerWireOutcome::Transport(_) => format!("{kind}_transport"),
        ScorerWireOutcome::ParseError(_) => format!("{kind}_parse"),
        ScorerWireOutcome::Skipped(_) | ScorerWireOutcome::TransportPolicyDenied(_) => {
            format!("{kind}_denied")
        }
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
        self.dispatch(
            "noul",
            &req.candidates,
            0,
            &req.wire_body,
            self.remaining(req.deadline_ms),
        )
    }

    fn score_choice_group(&self, req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        self.dispatch(
            "choice",
            &req.candidates,
            req.group_id,
            &req.wire_body,
            self.remaining(req.deadline_ms),
        )
    }

    fn probe_endpoint(&self, _req: &DoctorProbeRequest) -> ScorerWireOutcome {
        ScorerWireOutcome::Skipped(SkipReason::PreflightDenied)
    }
}
