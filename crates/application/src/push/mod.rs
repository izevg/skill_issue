//! Push-mode hook use cases (prompt submit, tool observation, and session lifecycle).

pub mod lifecycle;
pub mod prompt;
pub mod tool_observe;

use skill_issue_domain::activation::{
    Candidate, ScoreProvenance, Tier, classify_with_hysteresis, ema_update_bps,
};
use skill_issue_domain::governor::SkipReason;
use skill_issue_domain::session::{
    BindingStatus, ScoreObservation, ScoredCandidateInput, SessionRef,
};

use crate::ports::{
    EndpointPrivacyPolicy, FenceResult, GlobalConfig, IndexedSkillRecord, SessionSnapshot,
    SkippedTurnCommit, StateStorePort, SystemOneEndpointConfig,
};

pub use crate::scoring::ScorerRuntimeDeps as PushDeps;
pub use lifecycle::{LifecycleDeps, LifecycleEvent, LifecycleOutcome, handle_lifecycle_event};
pub use prompt::handle_user_prompt;
pub use tool_observe::{
    HostReceiptEvidence, McpInvocation, McpLoadPayload, McpLoadSkillObservation,
    McpVisibilityReceipt, ToolInput, ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest,
    handle_tool_observed,
};

/// Authenticated push hook prompt submission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptRequest {
    /// Verified harness-namespaced session reference and generation.
    pub session: SessionRef,
    /// Immutable prompt event identifier (dedup key).
    pub prompt_id: String,
    /// Optional independently verified host turn identifier (`M09`).
    pub host_turn_id: Option<String>,
    /// Digest of the prompt payload.
    pub request_digest: String,
    /// Authenticated immutable event timestamp in milliseconds.
    pub event_ts_ms: i64,
    /// Raw user prompt text (redacted before any outbound formatting).
    pub prompt: String,
    /// Optional approved project instructions (included only if allowed by policy).
    pub project_instructions: Option<String>,
    /// Optional approved recent dialogue turns (included only if allowed by policy).
    pub dialogue_turns: Vec<String>,
    /// True when the user explicitly asked to re-evaluate/recommend skills.
    pub explicit_reask: bool,
    /// True when this prompt represents a substantive topic/goal reset.
    pub reset_covered: bool,
    /// Exact extra UTF-8 bytes reserved in the recommendation footer (e.g. `session_token`) during packing.
    pub extra_footer_bytes: usize,
}

/// Compact recommendation frame emitted on push (never full `SKILL.md` contents).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRecommendation {
    /// Mode that produced scores (`"noul"` or `"choice"`).
    pub mode: &'static str,
    /// Required skill IDs emitted.
    pub required_ids: Vec<String>,
    /// Optional skill IDs emitted.
    pub optional_ids: Vec<String>,
    /// Exact compact UTF-8 recommendation frame.
    pub frame: String,
    /// True when served from cache with zero HTTP debit.
    pub from_cache: bool,
    /// True when a partial batch was tolerated (focus & anchor preserved/unupdated).
    pub partial_batch: bool,
    /// True when best-effort cache write failed.
    pub cache_write_degraded: bool,
    /// Physical POSTs emitted during this turn.
    pub posts_sent: u32,
}

/// Fail-open push hook outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    /// Compact recommendations emitted (or empty frame when abstained).
    Recommended(PushRecommendation),
    /// Turn skipped cleanly without HTTP spend.
    Skipped(SkipReason),
    /// Fail-open degradation carrying an explicit reason code and detail.
    Degraded {
        /// Machine-readable reason (`config_invalid`, `auth`, `transport`, `stale_fence`, etc.).
        reason: &'static str,
        /// Human-readable English diagnostic.
        detail: String,
    },
}

pub(super) struct TurnEnv {
    pub endpoint: SystemOneEndpointConfig,
    pub cfg: GlobalConfig,
    pub privacy: EndpointPrivacyPolicy,
    pub snapshot: SessionSnapshot,
    pub turn_seq: u64,
    pub owner_token: String,
    pub catalog_rev: u64,
    pub reset_topic: bool,
    pub topic_hashes: Vec<String>,
}

pub(super) struct PreparedTurn {
    pub env: TurnEnv,
    pub endpoint: SystemOneEndpointConfig,
    pub now_ms: u64,
    pub selected: Vec<IndexedSkillRecord>,
    pub used_weak_mask: u64,
    pub state: crate::scoring::ApprovedJudgeState,
    pub candidates: Vec<crate::ports::ScoredCandidateItem>,
}

pub(super) fn skip_ctx(
    env: &TurnEnv,
    req: &PromptRequest,
    reason: SkipReason,
    invalidate: bool,
    owned: bool,
) -> SkippedTurnCommit {
    SkippedTurnCommit {
        session: req.session.clone(),
        prompt_id: req.prompt_id.clone(),
        turn_seq: env.turn_seq,
        owner_token: owned.then(|| env.owner_token.clone()),
        event_ts_ms: req.event_ts_ms,
        reason,
        invalidate_anchor: invalidate,
        reset_pending: invalidate && env.reset_topic,
    }
}

fn topic_hashes(
    req: &PromptRequest,
    privacy: &EndpointPrivacyPolicy,
    cache: &dyn crate::ports::ScorerCachePort,
) -> Vec<String> {
    use skill_issue_domain::retrieval::{redact_secrets, tokenize_topic_drift};
    use std::collections::BTreeMap;

    let scope = req.session.canonical_bound_scope_key();
    let secrets: Vec<_> = privacy.extra_secrets.iter().map(String::as_str).collect();
    let dialogue = req
        .dialogue_turns
        .iter()
        .map(String::as_str)
        .filter(|_| privacy.allow_dialogue_history);
    let mut counts = BTreeMap::new();
    for text in std::iter::once(req.prompt.as_str()).chain(dialogue) {
        for token in tokenize_topic_drift(&redact_secrets(text, &secrets)) {
            *counts.entry(token).or_insert(0_usize) += 1;
        }
    }
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
        .into_iter()
        .take(32)
        .map(|(token, _)| cache.hash_topic_token(&scope, &token))
        .collect()
}

pub(super) fn goal_change(req: &PromptRequest) -> bool {
    let text = req.prompt.trim_start().to_lowercase();
    req.reset_covered
        || ["new task:", "new goal:", "switch topics", "change of plan:"]
            .iter()
            .any(|cue| text.starts_with(cue))
}

fn should_reset_topic(snapshot: &SessionSnapshot, req: &PromptRequest, hashes: &[String]) -> bool {
    use skill_issue_domain::retrieval::topic_drift_bps;

    if snapshot.reset_pending || goal_change(req) {
        return true;
    }
    if skill_issue_domain::governor::is_stable_ack(&req.prompt) {
        return false;
    }
    let current = hashes.iter().cloned().collect();
    let previous = snapshot
        .anchor
        .as_ref()
        .filter(|anchor| anchor.generation == req.session.generation)
        .map(|anchor| anchor.topic_hashes.iter().cloned().collect());
    topic_drift_bps(&current, previous.as_ref()) >= 7_000
}

pub(super) fn load_and_reserve(
    deps: &PushDeps<'_>,
    req: &PromptRequest,
) -> Result<(TurnEnv, u64), PushOutcome> {
    let (_, endpoint) = crate::scoring::validate_startup_config(deps.config)
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    let cfg = crate::scoring::load_scoped_config(deps.config, &req.session.scope.project_root)
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    let privacy = deps
        .config
        .load_endpoint_privacy(endpoint.canonical_identity())
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    let now_ms = deps.clock.now_ms();
    let topic_hashes = topic_hashes(req, &privacy, deps.cache);
    let owner_token = format!(
        "push-{}-{}-{}",
        req.session.generation, req.prompt_id, now_ms
    );
    let reserved = deps
        .store
        .reserve_and_claim_prompt(&crate::ports::ReservePromptRequest {
            session: req.session.clone(),
            prompt_id: req.prompt_id.clone(),
            host_turn_id: req.host_turn_id.clone(),
            request_digest: req.request_digest.clone(),
            event_ts_ms: req.event_ts_ms,
            owner_token: owner_token.clone(),
            substantive: prompt::substantive(req),
            reset_pending: goal_change(req),
        })
        .map_err(|e| degraded("store_unavailable", e.to_string()))?;
    let (turn_seq, catalog_rev, snapshot) = match reserved {
        crate::ports::PromptReservationOutcome::Reserved {
            turn_seq,
            catalog_revision,
            snapshot,
            ..
        } => (turn_seq, catalog_revision, *snapshot),
        crate::ports::PromptReservationOutcome::Duplicate => {
            return Err(PushOutcome::Skipped(SkipReason::Duplicate));
        }
        crate::ports::PromptReservationOutcome::InFlight => {
            return Err(PushOutcome::Skipped(SkipReason::InFlight));
        }
    };
    let reset_topic = should_reset_topic(&snapshot, req, &topic_hashes);
    Ok((
        TurnEnv {
            endpoint,
            cfg,
            privacy,
            snapshot,
            turn_seq,
            owner_token,
            catalog_rev,
            reset_topic,
            topic_hashes,
        },
        now_ms,
    ))
}

pub(super) fn degraded(reason: &'static str, detail: String) -> PushOutcome {
    PushOutcome::Degraded { reason, detail }
}

pub(super) fn commit_skip(store: &dyn StateStorePort, commit: &SkippedTurnCommit) -> PushOutcome {
    match store.commit_skipped_turn(commit) {
        Ok(FenceResult::Accepted(())) => PushOutcome::Skipped(commit.reason),
        Ok(FenceResult::StaleFence) => degraded("stale_fence", "turn fence invalidated".into()),
        Err(err) => degraded("store_unavailable", err.to_string()),
    }
}

pub(super) fn is_delivered_binding(
    snapshot: &SessionSnapshot,
    rec: &crate::ports::RetrievalSkill,
) -> bool {
    snapshot
        .bindings
        .iter()
        .any(|b| b.key == rec.key && b.status == BindingStatus::Delivered)
}

pub(super) fn build_candidate(
    env: &TurnEnv,
    rec: &IndexedSkillRecord,
    raw_bps: u16,
    prov: ScoreProvenance,
    passing_margin: Option<u16>,
) -> ScoredCandidateInput {
    let cfg = &env.cfg;
    let binding = env.snapshot.bindings.iter().find(|b| b.key == rec.key);
    let prior = binding.and_then(|b| b.score).filter(|_| !env.reset_topic);
    let prev_tier = prior.map_or(Tier::None, |score| score.tier);
    let (observed_bps, ema_bps) = match passing_margin {
        Some(margin) => (
            margin,
            prior.map_or(margin, |score| {
                ema_update_bps(score.ema_bps, margin, cfg.ema_alpha_bps)
            }),
        ),
        None => (0, 0),
    };
    let cand = Candidate {
        scope_root_id: rec.key.scope_root_id.clone(),
        skill_id: rec.key.skill_id.clone(),
        rel_path: rec.rel_path.clone(),
        scope_priority: rec.scope_priority,
        name: rec.name.clone(),
        ema_bps,
        raw_bps,
        score_prov: Some(prov),
        prev_tier,
        eligible_base: rec.available && rec.recommendable,
        workflow_only: rec.workflow_only,
        push_emission_eligible: true,
        pinned: rec.pinned,
        muted: rec.muted,
        requires: rec.requires.clone(),
        conflicts_with: rec.conflicts_with.clone(),
    };
    let tier = if cand.hard_eligible() {
        classify_with_hysteresis(cfg.policy, prev_tier, ema_bps, env.reset_topic, rec.pinned)
    } else {
        Tier::None
    };
    let eligible = cand.hard_eligible();
    ScoredCandidateInput {
        key: rec.key.clone(),
        observation: ScoreObservation {
            score_bps: observed_bps,
            ema_bps,
            tier,
            eligible,
        },
        candidate: cand,
    }
}

fn anchor_matches_env(
    anchor: &crate::ports::SemanticAnchor,
    env: &TurnEnv,
    req: &PromptRequest,
) -> bool {
    !anchor.unresolved_substantive
        && !anchor.topic_hashes.is_empty()
        && anchor.generation == req.session.generation
        && anchor.catalog_revision == env.catalog_rev
        && anchor.policy_revision == env.privacy.policy_revision
        && anchor.endpoint_key == env.endpoint.canonical_identity()
        && anchor.controls == crate::ports::SemanticControls::from(&env.cfg)
}

pub(super) fn is_stable_ack_skip(env: &TurnEnv, req: &PromptRequest) -> bool {
    if env.cfg.invocation.profile != skill_issue_domain::governor::InvocationProfile::Adaptive
        || req.explicit_reask
        || env.reset_topic
        || !skill_issue_domain::governor::is_stable_ack(&req.prompt)
        || env.snapshot.has_material_delta
    {
        return false;
    }
    env.snapshot
        .anchor
        .as_ref()
        .is_some_and(|anchor| anchor_matches_env(anchor, env, req))
}
