//! Unified invocation governor, read guard, and deferred workspace touch-set masks.

pub mod decision;
pub mod mcp_guard;
pub mod read_guard;
pub mod touch_set;

pub use decision::{
    AbstractCacheKey, AuthorizationState, CacheBatch, CachedObservation,
    ChoiceCandidateObservation, ChoiceGroup, ChoiceGroupObservation, CommittedPermit, DebitLedger,
    DecisionInputs, GovernorDecision, GrantRequest, InvocationConfig, InvocationProfile,
    NoulObservation, OperationScope, OrderedCandidateKey, OwnerState, PostLimit,
    ProjectInvocationOverride, ScoredObservations, SkipReason, UsageSnapshot,
    batch_complete_and_valid, cache_is_fresh, decide, is_stable_ack, resolve_observations,
    worst_case_posts,
};
pub use mcp_guard::{
    McpDegradedDisposition, McpDegradedFacts, McpLoadFacts, VerifiedMcpLoadWitness,
    classify_mcp_degraded, classify_mcp_load, derive_mcp_invocation_id, verify_mcp_load_promotion,
};
pub use read_guard::{
    MAX_SCAN_BYTES, MAX_TOKENS, NativeOrigin, NativePromotionInput, NativePromotionOutcome,
    ReadClass, ReadFileFacts, VerifiedNativeReadWitness, Visibility, classify_read_file,
    classify_shell_command, evaluate_native_promotion, verify_native_promotion,
};
pub use touch_set::{
    DOMAIN_BITS, FocusConsumption, FocusDiscard, TOUCH_WINDOW_MS, TouchFocus, TouchSet,
    consume_snapshot, consume_used_focus, discard_prior_task_focus, domain_tags_for_mask,
    fork_focus, invalidate_focus, map_workspace_path, observe_touch, reset_covered_focus,
    snapshot_domains, snapshot_touch,
};
