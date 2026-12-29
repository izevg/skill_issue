//! Abstract typed cache key and strict observation-batch completeness validation (`THM-GOV-02`).

use std::collections::BTreeSet;

const MAX_BPS: u16 = 10_000;

/// Ordered candidate identity included in `AbstractCacheKey`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderedCandidateKey {
    /// Opaque handle index (`s<handle>`).
    pub handle: u32,
    /// Scope root identifier.
    pub scope_root_id: String,
    /// Skill identifier.
    pub skill_id: String,
    /// Skill content fingerprint.
    pub fingerprint: String,
    /// Approved redacted prompt text.
    pub approved_prompt: String,
}

/// Choice-mode group boundary definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceGroup {
    /// Zero-based group index.
    pub id: u32,
    /// Ordered handles belonging to this group.
    pub handles: Vec<u32>,
}

/// Abstract typed product key covering all 11 cache identity fields (`THM-GOV-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbstractCacheKey {
    /// Cache schema version.
    pub schema_version: u32,
    /// Canonical endpoint identity digest.
    pub endpoint_key: String,
    /// Trimmed model pin.
    pub model_pin: String,
    /// Effective privacy/policy revision.
    pub policy_revision: u32,
    /// Scope digest isolating project, worktree, session, generation, or `"unbound"`.
    pub scope_digest: String,
    /// Scoped catalog fingerprint.
    pub catalog_fingerprint: String,
    /// Scoring mode (`"noul"` or `"choice"`).
    pub mode: String,
    /// Prompt template revision.
    pub template_revision: u32,
    /// Exact rendered judge state bytes.
    pub rendered_state: String,
    /// Ordered candidate identities and approved prompts.
    pub ordered_candidates: Vec<OrderedCandidateKey>,
    /// Authorized request bodies preserving group boundaries.
    pub authorized_request_bodies: Vec<String>,
    /// Ordered choice group boundaries (mandatory when `mode` is choice).
    pub choice_groups: Vec<ChoiceGroup>,
}

/// Single cached numeric observation with optional choice sentinel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedObservation {
    /// Opaque handle index.
    pub handle: u32,
    /// Quantized score in basis points `[0..=10_000]`.
    pub score_bps: u16,
    /// Zero-based group index.
    pub group_id: u32,
    /// Choice `__none__` sentinel basis points `[0..=10_000]`.
    pub none_bps: Option<u16>,
}

/// Stored cache batch with creation timestamp and TTL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheBatch {
    /// Full typed identity key.
    pub key: AbstractCacheKey,
    /// Creation timestamp in milliseconds.
    pub created_ms: u64,
    /// Stored TTL duration in milliseconds.
    pub ttl_ms: u64,
    /// Validated numeric observations.
    pub observations: Vec<CachedObservation>,
}

fn is_choice_mode(mode: &str) -> bool {
    mode == "choice" || mode.starts_with("choice-")
}

/// Strict freshness check bounded by BOTH stored TTL and effective config TTL:
/// `0 <= now_ms - created_ms < min(batch.ttl_ms, effective_ttl_ms)`.
pub fn cache_is_fresh(batch: &CacheBatch, now_ms: u64, effective_ttl_ms: u64) -> bool {
    let ttl = batch.ttl_ms.min(effective_ttl_ms);
    ttl > 0 && now_ms >= batch.created_ms && (now_ms - batch.created_ms) < ttl
}

fn choice_group_valid(group: &ChoiceGroup, observations: &[CachedObservation]) -> bool {
    let rows: Vec<&CachedObservation> = observations
        .iter()
        .filter(|o| o.group_id == group.id)
        .collect();
    let row_handles: Vec<u32> = rows.iter().map(|o| o.handle).collect();
    let expected: BTreeSet<u32> = group.handles.iter().copied().collect();
    let unique_handles: BTreeSet<u32> = row_handles.iter().copied().collect();
    let sentinel_count = rows.iter().filter(|o| o.none_bps.is_some()).count();
    rows.len() == group.handles.len() && unique_handles == expected && sentinel_count == 1
}

/// Validates exact handle order/uniqueness, ordered group IDs, and bounded choice sentinels.
pub fn batch_complete_and_valid(
    observations: &[CachedObservation],
    key: &AbstractCacheKey,
) -> bool {
    if observations.is_empty() {
        return false;
    }
    let bounds_ok = observations
        .iter()
        .all(|o| o.score_bps <= MAX_BPS && o.none_bps.is_none_or(|nb| nb <= MAX_BPS));
    let obs_handles: Vec<u32> = observations.iter().map(|o| o.handle).collect();
    let key_handles: Vec<u32> = key.ordered_candidates.iter().map(|c| c.handle).collect();
    let unique_handles: BTreeSet<u32> = obs_handles.iter().copied().collect();
    let expected_groups: Vec<u32> =
        (0..u32::try_from(key.authorized_request_bodies.len()).unwrap_or(u32::MAX)).collect();
    let obs_group_set: BTreeSet<u32> = observations.iter().map(|o| o.group_id).collect();
    let expected_group_set: BTreeSet<u32> = expected_groups.iter().copied().collect();
    let choice_ok = if is_choice_mode(&key.mode) {
        let cg_ids: Vec<u32> = key.choice_groups.iter().map(|g| g.id).collect();
        cg_ids == expected_groups
            && key
                .choice_groups
                .iter()
                .all(|g| choice_group_valid(g, observations))
    } else {
        true
    };
    bounds_ok
        && obs_handles == key_handles
        && unique_handles.len() == obs_handles.len()
        && obs_group_set == expected_group_set
        && choice_ok
}
