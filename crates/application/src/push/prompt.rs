//! Push-mode `UserPromptSubmit` orchestration following conditional Shape B guards.

use std::collections::BTreeMap;

use skill_issue_domain::activation::evaluate_push;
use skill_issue_domain::governor::{
    CachedObservation, InvocationProfile, OperationScope, SkipReason, domain_tags_for_mask,
    is_stable_ack,
};
use skill_issue_domain::retrieval::JudgeStateError;
use skill_issue_domain::session::FocusSnapshot;

use super::{
    PreparedTurn, PromptRequest, PushDeps, PushOutcome, PushRecommendation, TurnEnv,
    build_candidate, commit_skip, degraded, is_delivered_binding, skip_ctx,
};
use crate::ports::{
    FenceResult, IndexedSkillRecord, ScoredTurnCommit, SemanticAnchor, SemanticControls,
};
use crate::scoring::{
    ApprovedJudgeState, BatchRequest, BatchRunError, BatchRunOutput, ScoringDeps,
    pack_approved_state, redact_and_build_candidates, run_scored_batch, scope_digest_for_bound,
};

fn anchor_matches_env(anchor: &SemanticAnchor, env: &TurnEnv, req: &PromptRequest) -> bool {
    !anchor.unresolved_substantive
        && !anchor.topic_terms.is_empty()
        && anchor.generation == req.session.generation
        && anchor.catalog_revision == env.catalog_rev
        && anchor.policy_revision == env.privacy.policy_revision
        && anchor.endpoint_key == env.endpoint.canonical_identity()
        && anchor.controls == SemanticControls::from(&env.cfg)
}

fn is_stable_ack_skip(env: &TurnEnv, req: &PromptRequest) -> bool {
    if env.cfg.invocation.profile != InvocationProfile::Adaptive
        || req.explicit_reask
        || env.reset_topic
        || !is_stable_ack(&req.prompt)
        || env.snapshot.has_material_delta
    {
        return false;
    }
    env.snapshot
        .anchor
        .as_ref()
        .is_some_and(|a| anchor_matches_env(a, env, req))
}

fn stage1_query(req: &PromptRequest, weak_mask: u64) -> String {
    let tags = domain_tags_for_mask(weak_mask);
    if tags.is_empty() {
        req.prompt.clone()
    } else {
        format!("{} {}", req.prompt, tags.join(" "))
    }
}

fn select_stage1_records(
    deps: &PushDeps<'_>,
    env: &TurnEnv,
    req: &PromptRequest,
) -> Result<Vec<IndexedSkillRecord>, PushOutcome> {
    let eligible: Vec<IndexedSkillRecord> = deps
        .store
        .list_eligible_skills(&req.session.scope.project_root)
        .map_err(|e| degraded("store_unavailable", e.to_string()))?
        .into_iter()
        .filter(|rec| req.explicit_reask || !is_delivered_binding(&env.snapshot, rec))
        .collect();
    let enriched = stage1_query(req, env.snapshot.weak_touch_mask);
    crate::scoring::key_builder::select_semantic_shortlist(
        deps.store,
        &req.session.scope.project_root,
        &enriched,
        env.cfg.shortlist_max,
        eligible,
    )
    .map_err(|err| degraded("store_unavailable", err.to_string()))
}

fn pack_scoring_inputs(
    env: &TurnEnv,
    req: &PromptRequest,
    selected: &[IndexedSkillRecord],
) -> Result<(ApprovedJudgeState, Vec<crate::ports::ScoredCandidateItem>), SkipReason> {
    let candidates = redact_and_build_candidates(selected, &env.privacy)
        .map_err(|_| SkipReason::PreflightDenied)?;
    if candidates.is_empty() {
        return Err(SkipReason::PreflightDenied);
    }
    let dialogue_refs: Vec<&str> = req.dialogue_turns.iter().map(String::as_str).collect();
    let mask = env.snapshot.focus.as_ref().map_or(0, FocusSnapshot::strong);
    let state = pack_approved_state(
        &req.prompt,
        req.project_instructions.as_deref(),
        &dialogue_refs,
        mask,
        &env.privacy,
        env.cfg.state_max_chars,
    )
    .map_err(|err| match err {
        JudgeStateError::EmptyState => SkipReason::Empty,
        JudgeStateError::ResidualDeniedMaterial | JudgeStateError::BudgetExceeded => {
            SkipReason::PreflightDenied
        }
    })?;
    Ok((state, candidates))
}

fn prepare_turn(
    deps: &PushDeps<'_>,
    req: &PromptRequest,
    env: TurnEnv,
    now_ms: u64,
) -> Result<PreparedTurn, PushOutcome> {
    if !env.cfg.scorer_enabled || env.cfg.invocation.profile == InvocationProfile::PullOnly {
        return Err(commit_skip(
            deps.store,
            &skip_ctx(&env, req, SkipReason::ObservationOnly, substantive(req)),
        ));
    }
    if is_stable_ack_skip(&env, req) {
        return Err(commit_skip(
            deps.store,
            &skip_ctx(&env, req, SkipReason::StableAck, false),
        ));
    }
    let selected = select_stage1_records(deps, &env, req)?;
    if selected.is_empty() {
        return Err(commit_skip(
            deps.store,
            &skip_ctx(&env, req, SkipReason::Empty, true),
        ));
    }
    let (state, candidates) = pack_scoring_inputs(&env, req, &selected)
        .map_err(|reason| commit_skip(deps.store, &skip_ctx(&env, req, reason, true)))?;
    Ok(PreparedTurn {
        env,
        now_ms,
        selected,
        state,
        candidates,
    })
}

fn build_anchor_if_complete(
    turn: &PreparedTurn,
    req: &PromptRequest,
    partial: bool,
) -> Option<SemanticAnchor> {
    if partial {
        return None;
    }
    let topic_terms = turn.env.topic_terms.clone();
    (!topic_terms.is_empty()).then_some(SemanticAnchor {
        generation: req.session.generation,
        catalog_revision: turn.env.catalog_rev,
        policy_revision: turn.env.privacy.policy_revision,
        endpoint_key: turn.env.endpoint.canonical_identity().to_string(),
        controls: SemanticControls::from(&turn.env.cfg),
        topic_terms,
        unresolved_substantive: false,
    })
}

fn collect_scored_candidates(
    turn: &PreparedTurn,
    req: &PromptRequest,
    observations: &[CachedObservation],
) -> (
    Vec<skill_issue_domain::activation::Candidate>,
    Vec<(
        skill_issue_domain::session::SkillKey,
        skill_issue_domain::session::ScoreObservation,
    )>,
) {
    let obs_map: BTreeMap<u32, &CachedObservation> =
        observations.iter().map(|o| (o.handle, o)).collect();
    let (mut cands, mut scored_obs) = (Vec::new(), Vec::new());
    for item in &turn.candidates {
        let idx = usize::try_from(item.handle).unwrap_or(usize::MAX);
        if let (Some(rec), Some(obs)) = (turn.selected.get(idx), obs_map.get(&item.handle)) {
            let (cand, score) = build_candidate(&turn.env, req, rec, obs);
            scored_obs.push((rec.key.clone(), score));
            cands.push(cand);
        }
    }
    (cands, scored_obs)
}

fn commit_scored(
    deps: &PushDeps<'_>,
    req: &PromptRequest,
    turn: PreparedTurn,
    output: BatchRunOutput,
) -> PushOutcome {
    let (cands, scored_obs) = collect_scored_candidates(&turn, req, &output.observations);
    let act = evaluate_push(turn.env.cfg.policy, turn.env.reset_topic, &cands);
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
    let complete = !output.partial_batch;
    let commit = ScoredTurnCommit {
        session: req.session.clone(),
        prompt_id: req.prompt_id.clone(),
        turn_seq: turn.env.turn_seq,
        owner_token: turn.env.owner_token.clone(),
        catalog_revision: turn.env.catalog_rev,
        policy_revision: turn.env.privacy.policy_revision,
        endpoint_key: turn.env.endpoint.canonical_identity().to_string(),
        observations: scored_obs,
        final_list,
        focus: turn.env.snapshot.focus.clone(),
        consume_focus: complete,
        reset_covered: turn.env.reset_topic,
        required_exit_bps: turn.env.cfg.policy.req_exit_bps,
        event_ts_ms: req.event_ts_ms,
        new_anchor: build_anchor_if_complete(&turn, req, output.partial_batch),
        invalidate_anchor: !complete && substantive(req),
        reset_pending: !complete && turn.env.reset_topic,
    };
    match deps.store.commit_scored_turn(&commit) {
        Ok(FenceResult::Accepted(())) => PushOutcome::Recommended(PushRecommendation {
            mode: output.mode,
            required_ids: act.required.into_iter().map(|c| c.skill_id).collect(),
            optional_ids: act.optional.into_iter().map(|c| c.skill_id).collect(),
            frame: act.frame,
            from_cache: output.from_cache,
            partial_batch: output.partial_batch,
            cache_write_degraded: output.cache_write_degraded,
            posts_sent: output.posts_sent,
        }),
        Ok(FenceResult::StaleFence) => {
            degraded("stale_fence", "scored commit fence rejected".into())
        }
        Err(err) => degraded("store_unavailable", err.to_string()),
    }
}

fn map_batch_err(
    deps: &PushDeps<'_>,
    env: &TurnEnv,
    req: &PromptRequest,
    err: BatchRunError,
) -> PushOutcome {
    let invalidate = substantive(req);
    let (reason, skip_code, detail) = match err {
        BatchRunError::Skipped(r) => {
            return commit_skip(deps.store, &skip_ctx(env, req, r, invalidate));
        }
        BatchRunError::AuthFailed(d) => ("auth", SkipReason::AuthFailed, d),
        BatchRunError::TransportPolicyDenied(d) => {
            ("transport_policy_denied", SkipReason::PreflightDenied, d)
        }
        BatchRunError::Transport(d) => ("transport", SkipReason::BreakerDenied, d),
        BatchRunError::BadResponse(d) => ("bad_response", SkipReason::Empty, d),
        BatchRunError::StaleFence => {
            return degraded("stale_fence", "breaker fence rejected".into());
        }
        BatchRunError::StoreError(e) => return degraded("store_unavailable", e.to_string()),
    };
    match commit_skip(deps.store, &skip_ctx(env, req, skip_code, invalidate)) {
        PushOutcome::Degraded {
            reason: r,
            detail: d,
        } => degraded(r, d),
        PushOutcome::Skipped(_) | PushOutcome::Recommended(_) => degraded(reason, detail),
    }
}

/// Processes one authenticated `UserPromptSubmit` event with conditional commits and fail-open errors.
pub fn handle_user_prompt(deps: &PushDeps<'_>, req: &PromptRequest) -> PushOutcome {
    let (env, now_ms) = match super::load_and_reserve(deps, req) {
        Ok(reserved) => reserved,
        Err(outcome) => return outcome,
    };
    let release = skip_ctx(&env, req, SkipReason::DurableUnavailable, substantive(req));
    let outcome = match prepare_turn(deps, req, env, now_ms) {
        Ok(turn) => score_turn(deps, req, turn),
        Err(outcome) => outcome,
    };
    match deps.store.finish_prompt(&release) {
        Ok(()) => outcome,
        Err(err) => degraded("store_unavailable", err.to_string()),
    }
}

pub(super) fn substantive(req: &PromptRequest) -> bool {
    !is_stable_ack(&req.prompt) || req.reset_covered || req.explicit_reask
}

fn score_turn(deps: &PushDeps<'_>, req: &PromptRequest, turn: PreparedTurn) -> PushOutcome {
    let catalog_fp = format!("rev:{}", turn.env.catalog_rev);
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
        scope_digest: &scope_digest,
        catalog_fingerprint: &catalog_fp,
        rendered_state: &turn.state,
        candidates: &turn.candidates,
        deadline_ms: turn.now_ms.saturating_add(turn.env.cfg.timeout_hook_ms),
        debounce_session: (!req.explicit_reask && !super::goal_change(req)).then_some(&req.session),
    };
    let sdeps = ScoringDeps {
        store: deps.store,
        cache: deps.cache,
        scorer: deps.scorer,
        config: deps.config,
        clock: deps.clock,
    };
    match run_scored_batch(&sdeps, &batch_req) {
        Ok(output) => commit_scored(deps, req, turn, output),
        Err(err) => map_batch_err(deps, &turn.env, req, err),
    }
}
