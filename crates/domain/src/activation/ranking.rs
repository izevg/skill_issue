//! Strict total ordering, conflict exclusion, prerequisite promotion, and budget packing.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use super::policy::{
    Candidate, PackReason, PackResult, PolicyParams, Tier, frame_tokens_ceil, render_compact_frame,
    render_full_frame,
};

/// Canonical sort key enforcing strict total order (`THM-RANK-01`, `THM-RANK-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedCandidateKey<'a> {
    /// Score in basis points (sorted descending).
    pub score_bps: u16,
    /// Scope priority (sorted descending: project > extra > global).
    pub scope_priority: u16,
    /// Scope root identifier (sorted ascending bytewise UTF-8).
    pub scope_root_id: &'a str,
    /// Skill identifier (sorted ascending bytewise UTF-8).
    pub skill_id: &'a str,
    /// Relative path inside the scope root (sorted ascending bytewise UTF-8).
    pub rel_path: &'a str,
}

impl<'a> ScopedCandidateKey<'a> {
    /// Builds the canonical ordering key from a candidate.
    pub fn from_candidate(c: &'a Candidate) -> Self {
        Self {
            score_bps: c.ema_bps,
            scope_priority: c.scope_priority,
            scope_root_id: &c.scope_root_id,
            skill_id: &c.skill_id,
            rel_path: &c.rel_path,
        }
    }
}

/// Strict total comparator: `score DESC, scope_priority DESC, scope_root_id ASC, skill_id ASC, rel_path ASC`.
pub fn compare_candidates(a: &Candidate, b: &Candidate) -> Ordering {
    b.ema_bps
        .cmp(&a.ema_bps)
        .then_with(|| b.scope_priority.cmp(&a.scope_priority))
        .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
        .then_with(|| a.skill_id.cmp(&b.skill_id))
        .then_with(|| a.rel_path.cmp(&b.rel_path))
}

/// Returns a new deterministically sorted candidate vector (`THM-RANK-01`).
pub fn sort_candidates(candidates: &[Candidate]) -> Vec<Candidate> {
    let mut ranked = candidates.to_vec();
    ranked.sort_by(compare_candidates);
    ranked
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

fn select_tiers(
    params: PolicyParams,
    reset: bool,
    ranked: &[Candidate],
) -> (Vec<Candidate>, Vec<Candidate>) {
    let mut req = select_required(params, reset, ranked);
    let req_ids: BTreeSet<(&str, &str)> = req.iter().map(Candidate::scoped_id).collect();
    let mut overflow_opt: Vec<Candidate> = Vec::new();
    let mut opt_pool: Vec<Candidate> = Vec::new();
    for cand in ranked {
        if req_ids.contains(&cand.scoped_id()) {
            continue;
        }
        if qualifies_required(params, reset, cand) && req.len() == params.max_required {
            let collides_req = req.iter().any(|r| conflicts_sym(r, cand));
            if !collides_req {
                overflow_opt.push(cand.clone());
                continue;
            }
        }
        if qualifies_optional(params, reset, cand) {
            opt_pool.push(cand.clone());
        }
    }
    let mut combined_pool = overflow_opt;
    combined_pool.extend(opt_pool);
    let mut opt = promote_prereqs_cycle_safe(&req, &combined_pool);
    opt.truncate(params.max_optional);
    req.truncate(params.max_required);
    (req, opt)
}

fn pack_within_budget(
    max_tokens: usize,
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
        let full = render_full_frame(&required, &optional);
        if frame_tokens_ceil(&full) <= max_tokens {
            return PackResult {
                required,
                optional,
                frame: full,
                reason: PackReason::PackedFull,
            };
        }
        if !optional.is_empty() {
            optional.pop();
            continue;
        }
        if required.len() > 1 {
            required.pop();
            continue;
        }
        if let Some(single) = required.first() {
            let compact = render_compact_frame(single);
            if frame_tokens_ceil(&compact) <= max_tokens {
                return PackResult {
                    required,
                    optional,
                    frame: compact,
                    reason: PackReason::PackedCompact,
                };
            }
        }
        return PackResult {
            required: Vec::new(),
            optional: Vec::new(),
            frame: String::new(),
            reason: PackReason::BudgetExceeded,
        };
    }
}

/// Partitions candidates with coupled caps, conflict exclusion, cycle-safe prereq ordering,
/// and exact UTF-8 byte/token budget packing (`THM-ACT-01`, `05`, `06`, `THM-RANK-01`).
pub fn partition_and_pack(
    params: PolicyParams,
    reset: bool,
    candidates: &[Candidate],
) -> PackResult {
    let ranked = sort_candidates(candidates);
    let (required, optional) = select_tiers(params, reset, &ranked);
    pack_within_budget(params.max_recommendation_tokens, required, optional)
}
