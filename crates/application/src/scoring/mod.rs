//! Shared semantic scoring pipeline used by push hooks, pull search, and online eval.

pub mod key_builder;
mod phase;
pub mod pipeline;

use skill_issue_domain::governor::{CachedObservation, ScoredObservations, resolve_observations};

use crate::ApplicationError;
use crate::ports::{
    ClockPort, ConfigPort, DebitSessionFence, RuntimeTelemetry, ScorerCachePort, StateStorePort,
    SystemOneScorerPort,
};

fn observe_telemetry(
    deps: &ScoringDeps<'_>,
    req: &BatchRequest<'_>,
    observation: RuntimeTelemetry,
) {
    let session = match &req.session_fence {
        DebitSessionFence::PromptTurn { session, .. }
        | DebitSessionFence::BoundSearch { session, .. } => Some(session),
        DebitSessionFence::Unbound => None,
    };
    if let Err(error) = deps.store.record_runtime_telemetry(session, observation) {
        eprintln!("Runtime telemetry unavailable: {error}");
    }
}

/// Shared injected ports backing push prompts, pull search, and online evaluation.
pub struct ScorerRuntimeDeps<'a> {
    /// Durable state store.
    pub store: &'a dyn StateStorePort,
    /// Disposable `scores.sqlite3` cache.
    pub cache: &'a dyn ScorerCachePort,
    /// Single `/v1/systemone` wire transport.
    pub scorer: &'a dyn SystemOneScorerPort,
    /// Centralized config provider.
    pub config: &'a dyn ConfigPort,
    /// Clock source.
    pub clock: &'a dyn ClockPort,
}

/// Allowlisted public diagnostic code emitted when `Retry-After` overflows (`R23`).
pub const RETRY_AFTER_OVERFLOW_CODE: &str = "retry_after_overflow";

/// Projects an allowlisted bounded diagnostic code from internal transport error detail (`R23`).
/// Never echoes raw headers or arbitrary upstream transport text.
pub fn public_transport_diagnostic(detail: &str) -> Option<&'static str> {
    detail
        .contains("retry_after_overflow_saturated")
        .then_some(RETRY_AFTER_OVERFLOW_CODE)
}

/// Validates mode-specific observations and projects winning `(handle, margin_bps)` pairs (`B01`, `R21`).
pub fn resolve_scored_handles(
    mode: &'static str,
    observations: &[CachedObservation],
) -> Result<Vec<(u32, u16)>, ApplicationError> {
    let resolved = resolve_observations(mode, observations).map_err(|_| {
        ApplicationError::ScorerUnavailable {
            reason: "choice_sentinel_invalid".into(),
            detail: "choice sentinel missing or invalid".into(),
        }
    })?;
    Ok(match resolved {
        ScoredObservations::Noul(rows) => {
            rows.into_iter().map(|r| (r.handle, r.score_bps)).collect()
        }
        ScoredObservations::Choice(groups) => groups
            .into_iter()
            .flat_map(|g| {
                g.candidates
                    .iter()
                    .filter_map(|c| g.passing_margin(c.raw_bps).map(|margin| (c.handle, margin)))
                    .collect::<Vec<_>>()
            })
            .collect(),
    })
}

pub use key_builder::{
    ApprovedJudgeState, CACHE_SCHEMA_VERSION, CHOICE_GROUP_SIZE, KeyBuildParams, NOUL_CHUNK_SIZE,
    PROMPT_TEMPLATE_REVISION, build_choice_groups, build_mode_key, choice_wire_bodies,
    encode_choice_wire_body, encode_noul_wire_body, load_scoped_config, noul_wire_bodies,
    pack_approved_state, record_to_shortlist, redact_and_build_candidates, scope_digest_for_bound,
    scope_digest_unbound, score_lexical_candidates, validate_startup_config,
};
pub use pipeline::{
    BatchRequest, BatchRunError, BatchRunOutput, PreflightOutcome, ScoringDeps, ScoringOutcome,
    preflight_and_check_cache, run_live_scored_batch, run_scored_batch, try_write_cache,
};
