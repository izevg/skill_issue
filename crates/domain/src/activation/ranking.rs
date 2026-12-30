//! Canonical integer ranking, shadowing resolution, prerequisite promotion, and frame packing.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use super::policy::{
    Candidate, PackReason, PackResult, PolicyParams, Tier, frame_tokens_ceil_with_extra,
    render_compact_frame, render_full_frame,
};

/// Canonical sort key enforcing strict total order (`THM-RANK-01`, `THM-RANK-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedCandidateKey<'a> {
    /// Score in basis points (sorted descending).
    pub score_bps: u16,
    /// Scope root identifier (sorted ascending bytewise UTF-8).
    pub scope_root_id: &'a str,
    /// Skill identifier (sorted ascending bytewise UTF-8).
    pub skill_id: &'a str,
}

impl<'a> ScopedCandidateKey<'a> {
    /// Builds the canonical ordering key from a candidate.
    pub fn from_candidate(c: &'a Candidate) -> Self {
        Self {
            score_bps: c.ema_bps,
            scope_root_id: &c.scope_root_id,
            skill_id: &c.skill_id,
        }
    }
}

/// Strict total comparator matching `THM-RANK-02`:
/// `score_bps DESC, scope_root_id ASC, skill_id ASC`.
pub fn compare_candidates(a: &Candidate, b: &Candidate) -> Ordering {
    b.ema_bps
        .cmp(&a.ema_bps)
        .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
        .then_with(|| a.skill_id.cmp(&b.skill_id))
}

/// Returns a new deterministically sorted candidate vector (`THM-RANK-01`).
pub fn sort_candidates(candidates: &[Candidate]) -> Vec<Candidate> {
    let mut ranked = candidates.to_vec();
    ranked.sort_by(compare_candidates);
    ranked
}

fn shadowing_cmp(a: &Candidate, b: &Candidate) -> Ordering {
    b.scope_priority
        .cmp(&a.scope_priority)
        .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
        .then_with(|| a.rel_path.cmp(&b.rel_path))
}

/// Resolves per-`skill_id` shadowing winners using `(scope_priority DESC, scope_root_id ASC, rel_path ASC)`.
pub fn resolve_shadowing_winners(candidates: &[Candidate]) -> Vec<&Candidate> {
    let mut winners: BTreeMap<&str, &Candidate> = BTreeMap::new();
    for cand in candidates {
        match winners.get(cand.skill_id.as_str()) {
            None => {
                winners.insert(cand.skill_id.as_str(), cand);
            }
            Some(cur) if shadowing_cmp(cand, cur) == Ordering::Less => {
                winners.insert(cand.skill_id.as_str(), cand);
            }
            Some(_) => {}
        }
    }
    winners.into_values().collect()
}

fn conflicts_sym(a: &Candidate, b: &Candidate) -> bool {
    let a_key = (a.scope_root_id.clone(), a.skill_id.clone());
    let b_key = (b.scope_root_id.clone(), b.skill_id.clone());
    a.conflicts_with.contains(&b_key) || b.conflicts_with.contains(&a_key)
}

fn qualifies_required(params: PolicyParams, reset: bool, c: &Candidate) -> bool {
    if !c.push_eligible() {
        return false;
    }
    let tier =
        super::policy::classify_with_hysteresis(params, c.prev_tier, c.ema_bps, reset, c.pinned);
    tier == Tier::Required
}

fn qualifies_optional(params: PolicyParams, reset: bool, c: &Candidate) -> bool {
    if !c.push_eligible() {
        return false;
    }
    let tier =
        super::policy::classify_with_hysteresis(params, c.prev_tier, c.ema_bps, reset, false);
    matches!(tier, Tier::Optional | Tier::Required)
}

fn select_required(params: PolicyParams, reset: bool, ranked: &[Candidate]) -> Vec<Candidate> {
    let mut req: Vec<Candidate> = Vec::new();
    for cand in ranked {
        if req.len() >= params.max_required {
            break;
        }
        if !qualifies_required(params, reset, cand) || conflicts_sym(cand, cand) {
            continue;
        }
        let collides = req.iter().any(|accepted| {
            conflicts_sym(accepted, cand) || accepted.scoped_id() == cand.scoped_id()
        });
        if !collides {
            req.push(cand.clone());
        }
    }
    req
}

fn promote_prereqs_cycle_safe(req: &[Candidate], pool: &[Candidate]) -> Vec<Candidate> {
    let mut seen: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut ordered: Vec<Candidate> = Vec::new();
    for winner in req {
        for cand in pool {
            let key = (cand.scope_root_id.clone(), cand.skill_id.clone());
            let is_prereq = winner.requires.contains(&key);
            let req_conflict = req.iter().any(|r| conflicts_sym(r, cand));
            if is_prereq && !req_conflict && seen.insert(cand.scoped_id()) {
                ordered.push(cand.clone());
            }
        }
    }
    for cand in pool {
        if seen.insert(cand.scoped_id()) {
            ordered.push(cand.clone());
        }
    }
    ordered
}

/// Forms ONE ranked Optional pool matching Lean `Activation/Policy.lean:118-155`.
///
/// Pin-only candidates below the Optional threshold never enter the Optional pool,
/// and no separate overflow queue is prepended ahead of ranked Optional items.
fn select_tiers(
    params: PolicyParams,
    reset: bool,
    ranked: &[Candidate],
) -> (Vec<Candidate>, Vec<Candidate>) {
    let req = select_required(params, reset, ranked);
    let req_ids: BTreeSet<(&str, &str)> = req.iter().map(Candidate::scoped_id).collect();
    let opt_pool: Vec<Candidate> = ranked
        .iter()
        .filter(|cand| {
            !req_ids.contains(&cand.scoped_id()) && qualifies_optional(params, reset, cand)
        })
        .cloned()
        .collect();
    let mut opt = promote_prereqs_cycle_safe(&req, &opt_pool);
    opt.truncate(params.max_optional);
    (req, opt)
}

fn try_compact_or_exceeded(
    max_tokens: usize,
    extra_footer_bytes: usize,
    required: Vec<Candidate>,
) -> PackResult {
    if let Some(single) = required.first() {
        let compact = render_compact_frame(single);
        if frame_tokens_ceil_with_extra(&compact, extra_footer_bytes) <= max_tokens {
            return PackResult {
                required,
                optional: Vec::new(),
                frame: compact,
                reason: PackReason::PackedCompact,
            };
        }
    }
    PackResult {
        required: Vec::new(),
        optional: Vec::new(),
        frame: String::new(),
        reason: PackReason::BudgetExceeded,
    }
}

fn pack_within_budget(
    max_tokens: usize,
    extra_footer_bytes: usize,
    mut required: Vec<Candidate>,
    mut optional: Vec<Candidate>,
) -> PackResult {
    if required.is_empty() && optional.is_empty() {
        return PackResult {
            required,
            optional,
            frame: String::new(),
            reason: PackReason::Abstention,
        };
    }
    loop {
        if required.is_empty() && optional.is_empty() {
            return try_compact_or_exceeded(max_tokens, extra_footer_bytes, required);
        }
        let full = render_full_frame(&required, &optional);
        if frame_tokens_ceil_with_extra(&full, extra_footer_bytes) <= max_tokens {
            return PackResult {
                required,
                optional,
                frame: full,
                reason: PackReason::PackedFull,
            };
        }
        if optional.pop().is_some() {
            continue;
        }
        if required.len() > 1 {
            required.pop();
            continue;
        }
        return try_compact_or_exceeded(max_tokens, extra_footer_bytes, required);
    }
}

/// Partitions candidates with coupled caps, conflict exclusion, cycle-safe prereq ordering,
/// and exact UTF-8 byte/token budget packing (`THM-ACT-01`, `05`, `06`, `THM-RANK-01`).
pub fn partition_and_pack(
    params: PolicyParams,
    reset: bool,
    candidates: &[Candidate],
) -> PackResult {
    partition_and_pack_with_footer_bytes(params, reset, candidates, 0)
}

/// Partitions and packs candidates while reserving `extra_footer_bytes` for an attached footer
/// suffix (such as `session_token`) inside the exact UTF-8 token budget (`THM-ACT-06`).
pub fn partition_and_pack_with_footer_bytes(
    params: PolicyParams,
    reset: bool,
    candidates: &[Candidate],
    extra_footer_bytes: usize,
) -> PackResult {
    let ranked = sort_candidates(candidates);
    let (required, optional) = select_tiers(params, reset, &ranked);
    pack_within_budget(
        params.max_recommendation_tokens,
        extra_footer_bytes,
        required,
        optional,
    )
}
