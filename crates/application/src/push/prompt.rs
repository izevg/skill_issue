//! Push-mode `UserPromptSubmit` orchestration following conditional Shape B guards.

use std::collections::BTreeMap;

use skill_issue_domain::activation::ScoreProvenance;
use skill_issue_domain::governor::{
    InvocationProfile, OperationScope, ScoredObservations, SkipReason, domain_tags_for_mask,
    is_stable_ack, resolve_observations,
};
use skill_issue_domain::retrieval::JudgeStateError;
use skill_issue_domain::session::{FocusSnapshot, ScoredCandidateInput};

use super::{
    PreparedTurn, PromptRequest, PushDeps, PushOutcome, PushRecommendation, TurnEnv,
    build_candidate, commit_skip, degraded, goal_change, is_delivered_binding, skip_ctx,
};
use crate::ports::{
    ClaimPromptOwnerRequest, DebitSessionFence, FenceResult, IndexedSkillRecord,
    PromptOwnerOutcome, ScoredTurnCommit, SemanticAnchor, SemanticControls,
};
use crate::scoring::{
    ApprovedJudgeState, BatchRequest, BatchRunError, BatchRunOutput, NOUL_CHUNK_SIZE,
    PreflightOutcome, ScoringDeps, pack_approved_state, preflight_and_check_cache,
    redact_and_build_candidates, run_live_scored_batch, scope_digest_for_bound,
};

fn anchor_matches_env(anchor: &SemanticAnchor, env: &TurnEnv, req: &PromptRequest) -> bool {
    let Some(endpoint) = env.endpoint.as_ref() else {
        return false;
    };
    !anchor.unresolved_substantive
        && !anchor.topic_terms.is_empty()
        && anchor.generation == req.session.generation
        && anchor.catalog_revision == env.catalog_rev
        && anchor.policy_revision == env.privacy.policy_revision
        && anchor.endpoint_key == endpoint.canonical_identity()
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
) -> Result<(Vec<IndexedSkillRecord>, u64), PushOutcome> {
    let eligible: Vec<IndexedSkillRecord> = deps
        .store
        .list_eligible_skills(&req.session.scope.project_root)
        .map_err(|e| degraded("store_unavailable", e.to_string()))?
        .into_iter()
        .filter(|rec| req.explicit_reask || !is_delivered_binding(&env.snapshot, rec))
        .collect();
    let allow_weak = !goal_change(req) && eligible.len() > NOUL_CHUNK_SIZE;
    let weak_used = if allow_weak {
        env.snapshot.weak_touch_mask
    } else {
        0
    };
    let enriched = stage1_query(req, weak_used);
    let selected = crate::scoring::key_builder::select_semantic_shortlist(
        deps.store,
        &req.session.scope.project_root,
        &enriched,
        env.cfg.shortlist_max,
        eligible,
    )
    .map_err(|err| degraded("store_unavailable", err.to_string()))?;
    Ok((selected, weak_used))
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
    let mask = if goal_change(req) {
        0
    } else {
        env.snapshot.focus.as_ref().map_or(0, FocusSnapshot::strong)
    };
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
    let Some(endpoint) = env.endpoint.clone().filter(|_| {
        env.cfg.scorer_enabled && env.cfg.invocation.profile != InvocationProfile::PullOnly
    }) else {
        return Err(commit_skip(
            deps.store,
            &skip_ctx(
                &env,
                req,
                SkipReason::ObservationOnly,
                substantive(req),
                false,
            ),
        ));
    };
    if is_stable_ack_skip(&env, req) {
        return Err(commit_skip(
            deps.store,
            &skip_ctx(&env, req, SkipReason::StableAck, false, false),
        ));
    }
    let (selected, used_weak_mask) = select_stage1_records(deps, &env, req)?;
    if selected.is_empty() {
        return Err(commit_skip(
            deps.store,
            &skip_ctx(&env, req, SkipReason::Empty, true, false),
        ));
    }
    let (state, candidates) = pack_scoring_inputs(&env, req, &selected)
        .map_err(|reason| commit_skip(deps.store, &skip_ctx(&env, req, reason, true, false)))?;
    Ok(PreparedTurn {
        env,
        endpoint,
        now_ms,
        selected,
        used_weak_mask,
        state,
        candidates,
    })
}

fn build_anchor_if_complete(
    turn: &PreparedTurn,
    req: &PromptRequest,
    complete: bool,
) -> Option<SemanticAnchor> {
    if !complete {
        return None;
    }
    let topic_terms = turn.env.topic_terms.clone();
    (!topic_terms.is_empty()).then_some(SemanticAnchor {
        generation: req.session.generation,
        catalog_revision: turn.env.catalog_rev,
        policy_revision: turn.env.privacy.policy_revision,
        endpoint_key: turn.endpoint.canonical_identity().to_string(),
        controls: SemanticControls::from(&turn.env.cfg),
        topic_terms,
        unresolved_substantive: false,
    })
}

fn collect_scored_candidates(
    turn: &PreparedTurn,
    output: &BatchRunOutput,
) -> Result<Vec<ScoredCandidateInput>, PushOutcome> {
    let resolved = resolve_observations(output.mode, &output.observations)
        .map_err(|_| degraded("bad_response", "choice_sentinel_invalid".into()))?;
    let mut scores: BTreeMap<u32, (u16, ScoreProvenance)> = BTreeMap::new();
    match resolved {
        ScoredObservations::Noul(rows) => {
            for row in rows {
                scores.insert(row.handle, (row.score_bps, ScoreProvenance::Noul));
            }
        }
        ScoredObservations::Choice(groups) => {
            for group in groups {
                let prov = ScoreProvenance::Choice {
                    none_bps: group.none_bps,
                };
                for cand in group.candidates {
                    scores.insert(cand.handle, (cand.raw_bps, prov));
                }
            }
        }
    }
    let mut out = Vec::with_capacity(turn.candidates.len());
    for item in &turn.candidates {
        let idx = usize::try_from(item.handle).unwrap_or(usize::MAX);
        if let (Some(rec), Some(&(raw_bps, prov))) =
            (turn.selected.get(idx), scores.get(&item.handle))
        {
            out.push(build_candidate(&turn.env, rec, raw_bps, prov));
        }
    }
    Ok(out)
}

fn commit_scored(
    deps: &PushDeps<'_>,
    req: &PromptRequest,
    turn: PreparedTurn,
    output: BatchRunOutput,
    owned: bool,
) -> PushOutcome {
    let scored_inputs = match collect_scored_candidates(&turn, &output) {
        Ok(inputs) if !inputs.is_empty() => inputs,
        Ok(_) => return degraded("bad_response", "empty scored candidate set".into()),
        Err(outcome) => return outcome,
    };
    let complete = output.complete_coverage;
    let commit = ScoredTurnCommit {
        session: req.session.clone(),
        prompt_id: req.prompt_id.clone(),
        turn_seq: turn.env.turn_seq,
        owner_token: owned.then(|| turn.env.owner_token.clone()),
        catalog_revision: turn.env.catalog_rev,
        policy_revision: turn.env.privacy.policy_revision,
        endpoint_key: turn.endpoint.canonical_identity().to_string(),
        candidates: scored_inputs,
        policy: turn.env.cfg.policy,
        explicit_reask: req.explicit_reask,
        focus: turn.env.snapshot.focus.clone(),
        used_strong_mask: turn.state.used_read_domains(),
        used_weak_mask: turn.used_weak_mask,
        consume_focus: complete,
        topic_reset: turn.env.reset_topic,
        event_ts_ms: req.event_ts_ms,
        new_anchor: build_anchor_if_complete(&turn, req, complete),
        invalidate_anchor: !complete && substantive(req),
        reset_pending: !complete && turn.env.reset_topic,
    };
    match deps.store.commit_scored_turn(&commit) {
        Ok(FenceResult::Accepted(decision)) => PushOutcome::Recommended(PushRecommendation {
            mode: output.mode,
            required_ids: decision.required.into_iter().map(|k| k.skill_id).collect(),
            optional_ids: decision.optional.into_iter().map(|k| k.skill_id).collect(),
            frame: decision.frame,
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
    owned: bool,
) -> PushOutcome {
    let invalidate = substantive(req);
    let (reason, skip_code, detail) = match err {
        BatchRunError::Skipped(r) => {
            return commit_skip(deps.store, &skip_ctx(env, req, r, invalidate, owned));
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
    match commit_skip(
        deps.store,
        &skip_ctx(env, req, skip_code, invalidate, owned),
    ) {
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
    let release = skip_ctx(
        &env,
        req,
        SkipReason::DurableUnavailable,
        substantive(req),
        true,
    );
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

fn claim_live_owner(
    deps: &PushDeps<'_>,
    req: &PromptRequest,
    turn: &PreparedTurn,
) -> Result<(), PushOutcome> {
    let owner_lease_ms = turn.env.cfg.timeout_hook_ms.saturating_add(5_000);
    match deps.store.claim_prompt_owner(&ClaimPromptOwnerRequest {
        session: req.session.clone(),
        prompt_id: req.prompt_id.clone(),
        turn_seq: turn.env.turn_seq,
        catalog_revision: turn.env.catalog_rev,
        owner_token: turn.env.owner_token.clone(),
        owner_lease_ms,
        substantive: substantive(req),
        reset_pending: turn.env.reset_topic,
        event_ts_ms: req.event_ts_ms,
    }) {
        Ok(PromptOwnerOutcome::Claimed) => Ok(()),
        Ok(PromptOwnerOutcome::InFlight) => Err(PushOutcome::Skipped(SkipReason::InFlight)),
        Ok(PromptOwnerOutcome::StaleFence) => Err(degraded(
            "stale_fence",
            "prompt owner claim invalidated".into(),
        )),
        Err(err) => Err(degraded("store_unavailable", err.to_string())),
    }
}

fn score_turn(deps: &PushDeps<'_>, req: &PromptRequest, turn: PreparedTurn) -> PushOutcome {
    let catalog_fp = format!("rev:{}", turn.env.catalog_rev);
    let scope_digest = scope_digest_for_bound(&req.session);
    let batch_req = BatchRequest {
        endpoint: &turn.endpoint,
        privacy: &turn.env.privacy,
        invocation: &turn.env.cfg.invocation,
        breaker_params: turn.env.cfg.breaker,
        scope: OperationScope::PromptTurn {
            session_id: req.session.key.canonical_session_id(),
            turn_seq: turn.env.turn_seq,
        },
        session_fence: DebitSessionFence::PromptTurn {
            session: req.session.clone(),
            prompt_id: req.prompt_id.clone(),
            turn_seq: turn.env.turn_seq,
            owner_token: turn.env.owner_token.clone(),
        },
        scope_digest: &scope_digest,
        catalog_fingerprint: &catalog_fp,
        rendered_state: &turn.state,
        candidates: &turn.candidates,
        deadline_ms: turn.now_ms.saturating_add(turn.env.cfg.timeout_hook_ms),
        debounce_session: (!req.explicit_reask && !goal_change(req)).then_some(&req.session),
    };
    let sdeps = ScoringDeps {
        store: deps.store,
        cache: deps.cache,
        scorer: deps.scorer,
        config: deps.config,
        clock: deps.clock,
    };
    let (breaker, noul_key) = match preflight_and_check_cache(&sdeps, &batch_req) {
        Ok(PreflightOutcome::Cached(hit)) => return commit_scored(deps, req, turn, hit, false),
        Ok(PreflightOutcome::Ready { breaker, noul_key }) => (breaker, noul_key),
        Err(err) => return map_batch_err(deps, &turn.env, req, err, false),
    };
    if let Err(outcome) = claim_live_owner(deps, req, &turn) {
        return outcome;
    }
    match run_live_scored_batch(&sdeps, &batch_req, &breaker, &noul_key) {
        Ok(output) => commit_scored(deps, req, turn, output, true),
        Err(err) => map_batch_err(deps, &turn.env, req, err, true),
    }
}
