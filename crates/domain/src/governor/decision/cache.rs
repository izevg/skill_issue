//! Abstract typed cache key and strict observation-batch completeness validation (`THM-GOV-02`).

use std::collections::{BTreeMap, BTreeSet};

use crate::DomainError;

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
///
/// In `choice` mode every observation in a group MUST carry that group's exact validated
/// `none_bps: Some(n)`. In `noul` mode every observation MUST have `none_bps: None`.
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

/// Validated `noul` probability observation (no choice sentinel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoulObservation {
    /// Opaque handle index.
    pub handle: u32,
    /// Quantized score in basis points `[0..=10_000]`.
    pub score_bps: u16,
    /// Zero-based chunk index.
    pub group_id: u32,
}

/// Single candidate raw score inside a validated `choice` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChoiceCandidateObservation {
    /// Opaque handle index.
    pub handle: u32,
    /// Raw choice probability in basis points `[0..=10_000]`.
    pub raw_bps: u16,
}

/// Validated `choice` group carrying one shared `__none__` sentinel joined to all candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceGroupObservation {
    /// Zero-based group index.
    pub group_id: u32,
    /// Validated `__none__` sentinel basis points `[0..=10_000]`.
    pub none_bps: u16,
    /// All candidate raw scores in this group.
    pub candidates: Vec<ChoiceCandidateObservation>,
}

impl ChoiceGroupObservation {
    /// Returns the strict positive margin `raw_bps - none_bps` iff `raw_bps > none_bps`.
    pub fn passing_margin(&self, raw_bps: u16) -> Option<u16> {
        (raw_bps > self.none_bps).then(|| raw_bps - self.none_bps)
    }
}

/// Typed scoring observations separating direct `noul` from sentinel-gated `choice` groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScoredObservations {
    /// Direct `noul` scores.
    Noul(Vec<NoulObservation>),
    /// Group-bound `choice` scores where every candidate shares its group's `__none__` sentinel.
    Choice(Vec<ChoiceGroupObservation>),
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
    let sentinel = rows.first().and_then(|o| o.none_bps);
    let uniform_sentinel =
        sentinel.is_some_and(|s| s <= MAX_BPS && rows.iter().all(|o| o.none_bps == Some(s)));
    rows.len() == group.handles.len() && unique_handles == expected && uniform_sentinel
}

/// Resolves raw `CachedObservation` rows into typed `ScoredObservations`, enforcing that
/// `choice` groups have a single valid uniform sentinel across every member and `noul` rows
/// carry no sentinel.
pub fn resolve_observations(
    mode: &str,
    observations: &[CachedObservation],
) -> Result<ScoredObservations, DomainError> {
    if observations.is_empty() {
        return Err(DomainError::EmptyField("observations"));
    }
    if is_choice_mode(mode) {
        return resolve_choice_groups(observations);
    }
    let mut out = Vec::with_capacity(observations.len());
    for obs in observations {
        if obs.score_bps > MAX_BPS || obs.none_bps.is_some() {
            return Err(DomainError::InvalidThresholds("invalid noul observation"));
        }
        out.push(NoulObservation {
            handle: obs.handle,
            score_bps: obs.score_bps,
            group_id: obs.group_id,
        });
    }
    Ok(ScoredObservations::Noul(out))
}

fn resolve_choice_groups(
    observations: &[CachedObservation],
) -> Result<ScoredObservations, DomainError> {
    let mut grouped: BTreeMap<u32, Vec<&CachedObservation>> = BTreeMap::new();
    for obs in observations {
        if obs.score_bps > MAX_BPS {
            return Err(DomainError::InvalidThresholds("choice score out of range"));
        }
        grouped.entry(obs.group_id).or_default().push(obs);
    }
    let mut groups = Vec::with_capacity(grouped.len());
    for (group_id, rows) in grouped {
        let Some(sentinel) = rows.first().and_then(|o| o.none_bps) else {
            return Err(DomainError::InvalidThresholds("choice_sentinel_invalid"));
        };
        if sentinel > MAX_BPS || rows.iter().any(|o| o.none_bps != Some(sentinel)) {
            return Err(DomainError::InvalidThresholds("choice_sentinel_invalid"));
        }
        let candidates = rows
            .into_iter()
            .map(|o| ChoiceCandidateObservation {
                handle: o.handle,
                raw_bps: o.score_bps,
            })
            .collect();
        groups.push(ChoiceGroupObservation {
            group_id,
            none_bps: sentinel,
            candidates,
        });
    }
    Ok(ScoredObservations::Choice(groups))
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
        key.choice_groups.is_empty() && observations.iter().all(|o| o.none_bps.is_none())
    };
    bounds_ok
        && obs_handles == key_handles
        && unique_handles.len() == obs_handles.len()
        && obs_group_set == expected_group_set
        && choice_ok
}
