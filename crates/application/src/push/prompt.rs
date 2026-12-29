//! Push-mode `UserPromptSubmit` orchestration following Shape B guard ordering.

use std::collections::BTreeMap;

use skill_issue_domain::activation::evaluate_push;
use skill_issue_domain::governor::{
    CachedObservation, InvocationProfile, OperationScope, SkipReason, is_stable_ack,
};
use skill_issue_domain::retrieval::{
    JudgeStateError, ShortlistCandidate, ShortlistOutcome, Stage1Mode, select_shortlist,
};
use skill_issue_domain::session::{
    FocusSnapshot, ScoredTurn, SessionRegistry, SuppressionDecision, SuppressionReason,
    TransitionOutcome, should_suppress_reentry,
};

use super::{
    PromptRequest, PushDeps, PushOutcome, PushRecommendation, build_candidate, degraded, skip_turn,
};
use crate::ports::{
    EndpointPrivacyPolicy, GlobalConfig, IndexedSkillRecord, ScoredCandidateItem, StateStorePort,
    SystemOneEndpointConfig,
};
use crate::scoring::{
    BatchRequest, BatchRunError, BatchRunOutput, ScoringDeps, build_scored_candidates,
    load_scoped_config, noul_request_bodies, pack_approved_state, record_to_shortlist,
    run_scored_batch, scope_digest_for_bound, score_lexical_candidates,
};

struct TurnEnv {
    endpoint: SystemOneEndpointConfig,
    cfg: GlobalConfig,
    privacy: EndpointPrivacyPolicy,
    registry: SessionRegistry,
    turn_seq: u64,
}

struct PreparedTurn {
    env: TurnEnv,
    now_ms: u64,
    focus: Option<FocusSnapshot>,
    selected: Vec<IndexedSkillRecord>,
    state: String,
    candidates: Vec<ScoredCandidateItem>,
    debounced: bool,
}

fn is_stable_ack_skip(
    cfg: &GlobalConfig,
    registry: &SessionRegistry,
    req: &PromptRequest,
    focus: Option<&FocusSnapshot>,
) -> bool {
    if cfg.invocation.profile != InvocationProfile::Adaptive || !is_stable_ack(&req.prompt) {
        return false;
    }
    let has_anchor = registry
        .sessions
        .get(&req.session.key)
        .is_some_and(|s| s.last_applied_turn_seq > 0);
    has_anchor && focus.is_none_or(|f| f.strong() == 0)
}

fn select_stage1_records(
    deps: &PushDeps<'_>,
    cfg: &GlobalConfig,
    req: &PromptRequest,
    registry: &SessionRegistry,
) -> Result<Vec<IndexedSkillRecord>, PushOutcome> {
    let Some(session) = registry.sessions.get(&req.session.key) else {
        return Ok(Vec::new());
    };
    let eligible: Vec<IndexedSkillRecord> = deps
        .store
        .list_eligible_skills(&req.session.scope.project_root)
        .map_err(|e| degraded("store_unavailable", e.to_string()))?
        .into_iter()
        .filter(|rec| {
            should_suppress_reentry(session, &rec.key, 0, req.explicit_reask)
                != SuppressionDecision::Suppress(SuppressionReason::AlreadyDelivered)
        })
        .collect();
    if eligible.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_slot: BTreeMap<_, _> = eligible
        .iter()
        .map(|rec| (rec.key.slot_id(), rec.clone()))
        .collect();
    let inputs: Vec<ShortlistCandidate> = if eligible.len() <= 64 {
        eligible.iter().map(record_to_shortlist).collect()
    } else {
        score_lexical_candidates(
            deps.store,
            &req.session.scope.project_root,
            &req.prompt,
            &eligible,
        )
        .map_err(|e| degraded("store_unavailable", e.to_string()))?
    };
    let chosen = match select_shortlist(
        &req.prompt,
        &inputs,
        cfg.shortlist_max,
        Stage1Mode::OnlineSemantic,
    ) {
        ShortlistOutcome::FullPassThrough(v)
        | ShortlistOutcome::Shortlisted(v)
        | ShortlistOutcome::LexicalHits(v) => v,
        ShortlistOutcome::EmptyLexical => Vec::new(),
    };
    Ok(chosen
        .into_iter()
        .filter_map(|item| by_slot.remove(&(item.scope_root_id, item.skill_id)))
        .collect())
}

fn check_debounced(
    store: &dyn StateStorePort,
    cfg: &GlobalConfig,
    req: &PromptRequest,
    now_ms: u64,
    candidates: &[ScoredCandidateItem],
) -> bool {
    if cfg.invocation.profile != InvocationProfile::Adaptive || cfg.invocation.debounce_ms == 0 {
        return false;
    }
    let mark = match store.load_debounce_mark(&req.session.key) {
        Ok(Some(m)) => m,
        Ok(None) => return false,
        Err(_err) => return false,
    };
    mark.0 == noul_request_bodies(candidates).join("|")
        && now_ms.saturating_sub(mark.1) < cfg.invocation.debounce_ms
}

fn load_and_reserve(deps: &PushDeps<'_>, req: &PromptRequest) -> Result<TurnEnv, PushOutcome> {
    let endpoint = deps
        .config
        .load_endpoint_config()
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    let cfg = load_scoped_config(deps.config, &req.session.scope.project_root)
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    if !cfg.scorer_enabled {
        return Err(PushOutcome::Skipped(SkipReason::ObservationOnly));
    }
    let privacy = deps
        .config
        .load_endpoint_privacy(&endpoint.canonical_identity())
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    let mut registry = deps
        .store
        .load_registry()
        .map_err(|e| degraded("store_unavailable", e.to_string()))?;
    let Some(turn_seq) = registry.reserve_turn(
        &req.session,
        &req.prompt_id,
        &req.request_digest,
        req.event_ts_ms,
    ) else {
        return Err(PushOutcome::Skipped(SkipReason::Duplicate));
    };
    Ok(TurnEnv {
        endpoint,
        cfg,
        privacy,
        registry,
        turn_seq,
    })
}

fn prepare_turn(deps: &PushDeps<'_>, req: &PromptRequest) -> Result<PreparedTurn, PushOutcome> {
    let mut env = load_and_reserve(deps, req)?;
    if env.cfg.invocation.profile == InvocationProfile::PullOnly {
        return Err(skip_turn(
            deps.store,
            &mut env.registry,
            req,
            env.turn_seq,
            SkipReason::ObservationOnly,
        ));
    }
    let now_ms = deps.clock.now_ms();
    let focus = env.registry.snapshot_focus(&req.session, now_ms);
    if is_stable_ack_skip(&env.cfg, &env.registry, req, focus.as_ref()) {
        return Err(skip_turn(
            deps.store,
            &mut env.registry,
            req,
            env.turn_seq,
            SkipReason::StableAck,
        ));
    }
    let selected = select_stage1_records(deps, &env.cfg, req, &env.registry)?;
    if selected.is_empty() {
        return Err(skip_turn(
            deps.store,
            &mut env.registry,
            req,
            env.turn_seq,
            SkipReason::Empty,
        ));
    }
    let dialogue_refs: Vec<&str> = req.dialogue_turns.iter().map(String::as_str).collect();
    let mask = focus.as_ref().map_or(0, FocusSnapshot::strong);
    let state = pack_approved_state(
        &req.prompt,
        req.project_instructions.as_deref(),
        &dialogue_refs,
        (env.privacy.allow_read_signals, mask),
        &env.privacy.extra_secrets,
        env.cfg.state_max_chars,
    )
    .map_err(|err| {
        let reason = match err {
            JudgeStateError::EmptyState => SkipReason::Empty,
            JudgeStateError::ResidualDeniedMaterial | JudgeStateError::BudgetExceeded => {
                SkipReason::PreflightDenied
            }
        };
        skip_turn(deps.store, &mut env.registry, req, env.turn_seq, reason)
    })?;
    let candidates = build_scored_candidates(&selected);
    let debounced = check_debounced(deps.store, &env.cfg, req, now_ms, &candidates);
    Ok(PreparedTurn {
        env,
        now_ms,
        focus,
        selected,
        state,
        candidates,
        debounced,
    })
}

fn commit_scored(
    deps: &PushDeps<'_>,
    req: &PromptRequest,
    mut turn: PreparedTurn,
    output: BatchRunOutput,
) -> PushOutcome {
    let obs_map: BTreeMap<u32, &CachedObservation> =
        output.observations.iter().map(|o| (o.handle, o)).collect();
    let (mut candidates, mut scored_obs) = (Vec::new(), Vec::new());
    for (idx, rec) in turn.selected.iter().enumerate() {
        if let Some(obs) = obs_map.get(&u32::try_from(idx).unwrap_or(u32::MAX)) {
            let (cand, score) = build_candidate(
                &turn.env.registry,
                &turn.env.cfg,
                req,
                turn.env.turn_seq,
                rec,
                obs,
            );
            scored_obs.push((rec.key.clone(), score));
            candidates.push(cand);
        }
    }
    let act = evaluate_push(turn.env.cfg.policy, false, &candidates);
    let key_by_slot: BTreeMap<_, _> = turn
        .selected
        .iter()
        .map(|r| (r.key.slot_id(), r.key.clone()))
        .collect();
    let final_list: Vec<_> = act
        .required
        .iter()
        .chain(act.optional.iter())
        .filter_map(|c| {
            key_by_slot
                .get(&(c.scope_root_id.clone(), c.skill_id.clone()))
                .map(|k| (k.clone(), req.explicit_reask))
        })
        .collect();
    let rev = turn.env.registry.catalog.revision;
    let applied = turn.env.registry.apply_turn_scored(
        &req.session,
        &req.prompt_id,
        turn.env.turn_seq,
        ScoredTurn {
            catalog_revision: rev,
            observations: &scored_obs,
            final_list: &final_list,
            focus: turn.focus.as_ref(),
            reset_covered: false,
            required_exit_bps: turn.env.cfg.policy.req_exit_bps,
        },
        req.event_ts_ms,
    );
    if applied != TransitionOutcome::Applied {
        return degraded("store_unavailable", "failed to apply scored turn".into());
    }
    if let Err(err) = deps.store.save_registry(&turn.env.registry) {
        return degraded("store_unavailable", err.to_string());
    }
    if !output.from_cache
        && let Err(err) =
            deps.store
                .record_debounce_mark(&req.session.key, &output.batch_key_label, turn.now_ms)
    {
        return degraded("store_unavailable", err.to_string());
    }
    PushOutcome::Recommended(PushRecommendation {
        mode: output.mode,
        required_ids: act.required.into_iter().map(|c| c.skill_id).collect(),
        optional_ids: act.optional.into_iter().map(|c| c.skill_id).collect(),
        frame: act.frame,
        from_cache: output.from_cache,
        partial_batch: output.partial_batch,
        cache_write_degraded: output.cache_write_degraded,
        posts_sent: output.posts_sent,
    })
}

fn map_batch_err(
    store: &dyn StateStorePort,
    registry: &mut SessionRegistry,
    req: &PromptRequest,
    turn_seq: u64,
    err: BatchRunError,
) -> PushOutcome {
    let (reason, skip_code, detail) = match err {
        BatchRunError::Skipped(r) => return skip_turn(store, registry, req, turn_seq, r),
        BatchRunError::AuthFailed(d) => ("auth", SkipReason::AuthFailed, d),
        BatchRunError::TransportPolicyDenied(d) => {
            ("transport_policy_denied", SkipReason::PreflightDenied, d)
        }
        BatchRunError::Transport(d) => ("transport", SkipReason::BreakerDenied, d),
        BatchRunError::BadResponse(d) => ("bad_response", SkipReason::Empty, d),
        BatchRunError::StoreError(e) => return degraded("store_unavailable", e.to_string()),
    };
    match skip_turn(store, registry, req, turn_seq, skip_code) {
        PushOutcome::Degraded {
            reason: r,
            detail: d,
        } => degraded(r, d),
        PushOutcome::Skipped(_) | PushOutcome::Recommended(_) => degraded(reason, detail),
    }
}

/// Processes one authenticated `UserPromptSubmit` event with fail-open degradation.
pub fn handle_user_prompt(deps: &PushDeps<'_>, req: &PromptRequest) -> PushOutcome {
    let mut turn = match prepare_turn(deps, req) {
        Ok(t) => t,
        Err(out) => return out,
    };
    let catalog_fp = format!("rev:{}", turn.env.registry.catalog.revision);
    let scope_digest = scope_digest_for_bound(&req.session);
    let batch_req = BatchRequest {
        endpoint: &turn.env.endpoint,
        privacy: &turn.env.privacy,
        invocation: &turn.env.cfg.invocation,
        breaker_params: turn.env.cfg.breaker,
        scope: OperationScope::PromptTurn {
            session_id: format!("{:?}:{:?}", req.session.key.harness, req.session.key.host),
            turn_seq: turn.env.turn_seq,
        },
        is_push: true,
        scope_digest: &scope_digest,
        catalog_fingerprint: &catalog_fp,
        rendered_state: &turn.state,
        candidates: &turn.candidates,
        deadline_ms: turn.now_ms.saturating_add(turn.env.cfg.timeout_hook_ms),
        debounced: turn.debounced,
    };
    let sdeps = ScoringDeps {
        store: deps.store,
        cache: deps.cache,
        scorer: deps.scorer,
        clock: deps.clock,
    };
    match run_scored_batch(&sdeps, &batch_req) {
        Ok(output) => commit_scored(deps, req, turn, output),
        Err(err) => map_batch_err(
            deps.store,
            &mut turn.env.registry,
            req,
            turn.env.turn_seq,
            err,
        ),
    }
}
