//! Unified invocation governor, read guard, and deferred workspace touch-set masks.

pub mod decision;
pub mod read_guard;
pub mod touch_set;

pub use decision::{
    AbstractCacheKey, AdmissionInput, CacheBatch, CachedObservation, ChoiceGroup, DecisionInputs,
    GovernorDecision, InvocationConfig, InvocationProfile, OrderedCandidateKey, PostLimit,
    SkipReason, UsageSnapshot, batch_complete_and_valid, cache_is_fresh, debit_one, decide,
    is_stable_ack, worst_case_posts,
};
pub use read_guard::{
    MAX_SCAN_BYTES, MAX_TOKENS, NativeOrigin, NativePromotionInput, NativePromotionOutcome,
    ReadClass, ReadFileFacts, Visibility, classify_read_file, classify_shell_command,
    evaluate_native_promotion,
};
pub use touch_set::{
    DOMAIN_BITS, TOUCH_WINDOW_MS, TouchFocus, TouchSet, consume_snapshot, domain_tags_for_mask,
    fork_focus, invalidate_focus, map_workspace_path, observe_touch,
};
