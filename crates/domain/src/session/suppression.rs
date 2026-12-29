//! Presence and push-suppression predicates (`THM-SM-03`, `THM-SM-09`, `THM-SM-11`).

use std::collections::BTreeSet;

use crate::activation::{Candidate, Tier};

use super::model::{
    BindingReason, BindingRecord, BindingStatus, SessionState, SkillKey, SuppressionDecision,
    SuppressionReason,
};
use super::scoring_types::ScoredTurn;

/// True iff `binding` represents verified full delivery for the exact active `key`
/// and `session.session_ref.generation` (`THM-SM-03`, `THM-SM-09`).
///
/// Delivery via `Mcp`, `Cli`, and `Native` all establish the exact same presence predicate.
pub fn is_present(session: &SessionState, binding: &BindingRecord, active_key: &SkillKey) -> bool {
    binding.status == BindingStatus::Delivered
        && binding.generation == session.session_ref.generation
        && binding.key == *active_key
}

/// Determines whether a push recommendation for `active_key` must be suppressed.
pub fn should_suppress(session: &SessionState, active_key: &SkillKey) -> SuppressionDecision {
    should_suppress_reentry(session, active_key, 0, false)
}

/// Push suppression check including cooldown and explicit re-ask (`THM-SM-11`).
pub fn should_suppress_reentry(
    session: &SessionState,
    active_key: &SkillKey,
    turn_seq: u64,
    explicit_reask: bool,
) -> SuppressionDecision {
    let Some(binding) = session.bindings.get(&active_key.slot_id()) else {
        return SuppressionDecision::Allow;
    };
    if is_present(session, binding, active_key) {
        return SuppressionDecision::Suppress(SuppressionReason::AlreadyDelivered);
    }
    if binding.generation != session.session_ref.generation || binding.key != *active_key {
        return SuppressionDecision::Allow;
    }
    match binding.status {
        BindingStatus::LoadPending(_) => {
            SuppressionDecision::Suppress(SuppressionReason::LoadPending)
        }
        BindingStatus::Recommended => {
            let cooled = binding
                .last_recommended_turn
                .is_none_or(|last| turn_seq.saturating_sub(last) >= session.cooldown_turns);
            if explicit_reask || (binding.reentry_armed && cooled) {
                SuppressionDecision::Allow
            } else {
                SuppressionDecision::Suppress(SuppressionReason::AlreadyRecommended)
            }
        }
        _ => SuppressionDecision::Allow,
    }
}

fn conflicts_with_emitted(
    item: &Candidate,
    required: &[Candidate],
    optional: &[Candidate],
) -> bool {
    let slot = (item.scope_root_id.clone(), item.skill_id.clone());
    required.iter().chain(optional).any(|winner| {
        let winner_slot = (winner.scope_root_id.clone(), winner.skill_id.clone());
        item.conflicts_with.contains(&winner_slot) || winner.conflicts_with.contains(&slot)
    })
}

pub(crate) fn record_non_emitted_reasons(
    session: &mut SessionState,
    turn_seq: u64,
    turn: ScoredTurn<'_>,
    emitted: &BTreeSet<(String, String)>,
    required: &[Candidate],
    optional: &[Candidate],
) {
    for item in turn.candidates {
        let slot = item.key.slot_id();
        if emitted.contains(&slot) {
            continue;
        }
        let reason = if item.candidate.muted {
            BindingReason::Muted
        } else if !item.observation.eligible || item.observation.tier == Tier::None {
            BindingReason::Abstain
        } else if should_suppress_reentry(session, &item.key, turn_seq, turn.explicit_reask)
            != SuppressionDecision::Allow
        {
            BindingReason::CooldownSuppressed
        } else if conflicts_with_emitted(&item.candidate, required, optional) {
            BindingReason::ConflictSuppressed
        } else {
            BindingReason::Abstain
        };
        if let Some(entry) = session.bindings.get_mut(&slot)
            && entry.status != BindingStatus::Delivered
        {
            entry.last_reason = Some(reason);
        }
    }
}

pub(crate) fn mark_recommended(
    session: &mut SessionState,
    key: &SkillKey,
    turn_seq: u64,
    tier: Tier,
) {
    if let Some(entry) = session.bindings.get_mut(&key.slot_id()) {
        entry.status = BindingStatus::Recommended;
        entry.reentry_armed = false;
        entry.rec_count = entry.rec_count.saturating_add(1);
        entry.last_recommended_turn = Some(turn_seq);
        entry.last_reason = Some(if tier == Tier::Required {
            BindingReason::RequiredMatch
        } else {
            BindingReason::OptionalMatch
        });
        if let Some(score) = entry.score.as_mut() {
            score.tier = tier;
        }
    }
}
