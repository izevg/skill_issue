//! Push-mode hook use cases (prompt submit, tool observation, and session lifecycle).

pub mod lifecycle;
pub mod prompt;
pub mod tool_observe;

use skill_issue_domain::governor::SkipReason;
use skill_issue_domain::session::SessionRef;

use crate::ports::StateStorePort;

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
    /// Optional approved project instructions.
    pub project_instructions: Option<String>,
    /// Optional approved recent dialogue turns.
    pub dialogue_turns: Vec<String>,
    /// True when the user explicitly asked to re-evaluate/recommend skills.
    pub explicit_reask: bool,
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
    /// True when a partial batch was tolerated.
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
        /// Machine-readable reason (`config_invalid`, `auth`, `transport`, etc.).
        reason: &'static str,
        /// Human-readable English diagnostic.
        detail: String,
    },
}

pub(super) fn degraded(reason: &'static str, detail: String) -> PushOutcome {
    PushOutcome::Degraded { reason, detail }
}

pub(super) fn skip_turn(
    store: &dyn StateStorePort,
    registry: &mut skill_issue_domain::session::SessionRegistry,
    req: &PromptRequest,
    turn_seq: u64,
    reason: SkipReason,
) -> PushOutcome {
    if registry.apply_turn_skipped(&req.session, &req.prompt_id, turn_seq, req.event_ts_ms)
        == skill_issue_domain::session::TransitionOutcome::Applied
        && let Err(err) = store.save_registry(registry)
    {
        return degraded("store_unavailable", err.to_string());
    }
    PushOutcome::Skipped(reason)
}

pub(super) fn build_candidate(
    registry: &skill_issue_domain::session::SessionRegistry,
    cfg: &crate::ports::GlobalConfig,
    req: &PromptRequest,
    turn_seq: u64,
    rec: &crate::ports::IndexedSkillRecord,
    obs: &skill_issue_domain::governor::CachedObservation,
) -> (
    skill_issue_domain::activation::Candidate,
    skill_issue_domain::session::ScoreObservation,
) {
    use skill_issue_domain::activation::{
        Candidate, ScoreProvenance, Tier, classify_with_hysteresis, ema_update_bps,
    };
    use skill_issue_domain::session::{
        ScoreObservation, SuppressionDecision, should_suppress_reentry,
    };
    let session = registry.sessions.get(&req.session.key);
    let prev = session
        .and_then(|s| s.bindings.get(&rec.key.slot_id()))
        .filter(|b| b.generation == req.session.generation && b.key == rec.key)
        .and_then(|b| b.score);
    let (prev_ema, prev_tier) = prev.map_or((0, Tier::None), |s| (s.ema_bps, s.tier));
    let ema_bps = ema_update_bps(prev_ema, obs.score_bps, cfg.ema_alpha_bps);
    let prov = obs
        .none_bps
        .map_or(ScoreProvenance::Noul, |none_bps| ScoreProvenance::Choice {
            none_bps,
        });
    let push_ok = session.is_some_and(|s| {
        should_suppress_reentry(s, &rec.key, turn_seq, req.explicit_reask)
            == SuppressionDecision::Allow
    });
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
    let tier = classify_with_hysteresis(cfg.policy, prev_tier, ema_bps, false, rec.pinned);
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
