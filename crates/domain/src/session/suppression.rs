//! Presence and push-suppression predicates (`THM-SM-03`, `THM-SM-09`, `THM-SM-11`).

use super::model::{
    BindingRecord, BindingStatus, SessionState, SkillKey, SuppressionDecision, SuppressionReason,
};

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
