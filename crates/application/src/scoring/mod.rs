//! Shared semantic scoring pipeline used by push hooks, pull search, and online eval.

pub mod key_builder;
mod phase;
pub mod pipeline;

use crate::ports::{ClockPort, ConfigPort, ScorerCachePort, StateStorePort, SystemOneScorerPort};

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

pub use key_builder::{
    CACHE_SCHEMA_VERSION, PROMPT_TEMPLATE_REVISION, build_choice_groups, build_noul_key,
    build_scored_candidates, choice_request_bodies, load_scoped_config, noul_request_bodies,
    pack_approved_state, record_to_shortlist, scope_digest_for_bound, scope_digest_unbound,
    score_lexical_candidates,
};
pub use pipeline::{
    BatchRequest, BatchRunError, BatchRunOutput, ScoringDeps, ScoringOutcome, run_scored_batch,
    try_write_cache,
};
