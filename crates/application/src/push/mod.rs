//! Push-mode hook use cases (prompt submit, tool observation, and session lifecycle).

pub mod lifecycle;
pub mod prompt;
pub mod tool_observe;

use skill_issue_domain::activation::{
    Candidate, ScoreProvenance, Tier, classify_with_hysteresis, ema_update_bps,
};
use skill_issue_domain::governor::{CachedObservation, SkipReason};
use skill_issue_domain::session::{BindingStatus, ScoreObservation, SessionRef};

use crate::ports::{
    BindingSnapshot, EndpointPrivacyPolicy, FenceResult, GlobalConfig, IndexedSkillRecord,
    ScoredCandidateItem, SessionSnapshot, SkippedTurnCommit, StateStorePort,
    SystemOneEndpointConfig,
};

pub use crate::scoring::ScorerRuntimeDeps as PushDeps;
pub use lifecycle::{LifecycleDeps, LifecycleEvent, LifecycleOutcome, handle_lifecycle_event};
pub use prompt::handle_user_prompt;
pub use tool_observe::{
    HostReceiptEvidence, ToolInput, ToolObserveDeps, ToolObserveOutcome, ToolObserveRequest,
    handle_tool_observed,
};

/// Authenticated push hook prompt submission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptRequest {
    /// Verified harness-namespaced session reference and generation.
    pub session: SessionRef,
    /// Immutable prompt event identifier (dedup key).
    pub prompt_id: String,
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
}

pub(super) struct PreparedTurn {
    pub env: TurnEnv,
    pub now_ms: u64,
    pub selected: Vec<IndexedSkillRecord>,
    pub state: String,
    pub candidates: Vec<ScoredCandidateItem>,
    pub batch_identity: String,
    pub debounced: bool,
}

pub(super) fn skip_ctx(
    env: &TurnEnv,
    req: &PromptRequest,
    reason: SkipReason,
    invalidate: bool,
) -> SkippedTurnCommit {
    SkippedTurnCommit {
        session: req.session.clone(),
        prompt_id: req.prompt_id.clone(),
        turn_seq: env.turn_seq,
        owner_token: env.owner_token.clone(),
        event_ts_ms: req.event_ts_ms,
        reason,
        invalidate_anchor: invalidate,
    }
}

pub(super) fn check_debounced(
    deps: &PushDeps<'_>,
    env: &TurnEnv,
    req: &PromptRequest,
    now_ms: u64,
    batch_identity: &str,
) -> Result<bool, PushOutcome> {
    if env.cfg.invocation.profile != skill_issue_domain::governor::InvocationProfile::Adaptive
        || req.explicit_reask
        || env.cfg.invocation.debounce_ms == 0
    {
        return Ok(false);
    }
    let mark = deps
        .store
        .load_debounce_mark(&req.session)
        .map_err(|e| degraded("store_unavailable", e.to_string()))?;
    Ok(mark.is_some_and(|m| {
        m.generation == req.session.generation
            && m.batch_identity == batch_identity
            && now_ms.saturating_sub(m.admitted_ms) < env.cfg.invocation.debounce_ms
    }))
}

pub(super) fn load_and_reserve(
    deps: &PushDeps<'_>,
    req: &PromptRequest,
) -> Result<(TurnEnv, u64), PushOutcome> {
    let endpoint = deps
        .config
        .load_endpoint_config()
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    let cfg = crate::scoring::load_scoped_config(deps.config, &req.session.scope.project_root)
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    if !cfg.scorer_enabled {
        return Err(PushOutcome::Skipped(SkipReason::ObservationOnly));
    }
    let privacy = deps
        .config
        .load_endpoint_privacy(endpoint.canonical_identity())
        .map_err(|e| degraded("config_invalid", e.to_string()))?;
    let now_ms = deps.clock.now_ms();
    let snapshot = deps
        .store
        .load_session_snapshot(&req.session, now_ms)
        .map_err(|e| degraded("store_unavailable", e.to_string()))?
        .ok_or(PushOutcome::Skipped(SkipReason::Duplicate))?;
    let owner_token = format!(
        "push-{}-{}-{}",
        req.session.generation, req.prompt_id, now_ms
    );
    let reserved = deps
        .store
        .reserve_and_claim_prompt(&crate::ports::ReservePromptRequest {
            session: req.session.clone(),
            prompt_id: req.prompt_id.clone(),
            request_digest: req.request_digest.clone(),
            event_ts_ms: req.event_ts_ms,
            owner_token: owner_token.clone(),
        })
        .map_err(|e| degraded("store_unavailable", e.to_string()))?;
    let (turn_seq, catalog_rev) = match reserved {
        crate::ports::PromptReservationOutcome::Reserved {
            turn_seq,
            catalog_revision,
            ..
        } => (turn_seq, catalog_revision),
        crate::ports::PromptReservationOutcome::Duplicate => {
            return Err(PushOutcome::Skipped(SkipReason::Duplicate));
        }
        crate::ports::PromptReservationOutcome::InFlight => {
            return Err(PushOutcome::Skipped(SkipReason::InFlight));
        }
    };
    Ok((
        TurnEnv {
            endpoint,
            cfg,
            privacy,
            snapshot,
            turn_seq,
            owner_token,
            catalog_rev,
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

pub(super) fn is_delivered_binding(snapshot: &SessionSnapshot, rec: &IndexedSkillRecord) -> bool {
    snapshot
        .bindings
        .iter()
        .any(|b| b.key == rec.key && b.status == BindingStatus::Delivered)
}

fn push_allowed_for_binding(
    binding: Option<&BindingSnapshot>,
    turn_seq: u64,
    explicit_reask: bool,
) -> bool {
    let Some(b) = binding else {
        return true;
    };
    match b.status {
        BindingStatus::Delivered | BindingStatus::LoadPending(_) => false,
        BindingStatus::Recommended => {
            let cooled = b
                .last_recommended_turn
                .is_none_or(|last| turn_seq.saturating_sub(last) >= 2);
            explicit_reask || (b.reentry_armed && cooled)
        }
        BindingStatus::Fresh
        | BindingStatus::Eligible
        | BindingStatus::LoadUnknown
        | BindingStatus::Deactivated => true,
    }
}

pub(super) fn build_candidate(
    snapshot: &SessionSnapshot,
    cfg: &GlobalConfig,
    req: &PromptRequest,
    turn_seq: u64,
    rec: &IndexedSkillRecord,
    obs: &CachedObservation,
) -> (Candidate, ScoreObservation) {
    let binding = snapshot
        .bindings
        .iter()
        .find(|b| b.key.slot_id() == rec.key.slot_id() && b.key == rec.key);
    let (prev_ema, prev_tier) = binding
        .and_then(|b| b.score)
        .map_or((0, Tier::None), |s| (s.ema_bps, s.tier));
    let ema_bps = ema_update_bps(prev_ema, obs.score_bps, cfg.ema_alpha_bps);
    let prov = obs
        .none_bps
        .map_or(ScoreProvenance::Noul, |none_bps| ScoreProvenance::Choice {
            none_bps,
        });
    let push_ok = push_allowed_for_binding(binding, turn_seq, req.explicit_reask);
    let cand = Candidate {
        scope_root_id: rec.key.scope_root_id.clone(),
        skill_id: rec.key.skill_id.clone(),
        rel_path: rec.rel_path.clone(),
        scope_priority: rec.scope_priority,
        name: rec.name.clone(),
        ema_bps,
        raw_bps: obs.score_bps,
        score_prov: Some(prov),
        prev_tier,
        eligible_base: rec.available,
        workflow_only: rec.workflow_only,
        push_emission_eligible: push_ok,
        pinned: rec.pinned,
        muted: rec.muted,
        requires: rec.requires.clone(),
        conflicts_with: rec.conflicts_with.clone(),
    };
    let tier = classify_with_hysteresis(
        cfg.policy,
        prev_tier,
        ema_bps,
        req.reset_covered,
        rec.pinned,
    );
    let eligible = cand.push_eligible();
    (
        cand,
        ScoreObservation {
            score_bps: obs.score_bps,
            ema_bps,
            tier,
            eligible,
        },
    )
}
