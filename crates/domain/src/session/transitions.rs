//! Pure state transitions implementing `THM-SM-01`..`THM-SM-12`.

use super::model::{
    BindingRecord, BindingStatus, DeliveryChannel, PendingSlot, SessionEvent, SessionRef,
    SessionState, SkillKey, SuppressionDecision, TerminalPayload, TransitionOutcome,
};
use super::suppression::should_suppress_reentry;

fn map_key(key: &SkillKey) -> (String, String) {
    (key.scope_root_id.clone(), key.skill_id.clone())
}

fn can_admit(state: &SessionState, target: &SessionRef, event_id: &str) -> bool {
    !state.retired
        && !event_id.is_empty()
        && !state.seen_events.contains(event_id)
        && state.session_ref.matches_exact(target)
}

/// Applies a single validated event to `state`, returning whether it took effect.
pub fn apply_event(state: &mut SessionState, event: SessionEvent) -> TransitionOutcome {
    match event {
        SessionEvent::EmitRecommendation {
            target,
            event_id,
            key,
            turn_seq,
            explicit_reask,
        } => apply_recommendation(state, &target, &event_id, &key, turn_seq, explicit_reask),
        SessionEvent::RequestLoad {
            target,
            event_id,
            key,
            slot,
        } => apply_request_load(state, &target, &event_id, &key, slot),
        SessionEvent::LoadTerminal { .. } => apply_load_terminal(state, event),
        SessionEvent::NativeReadObserved { .. } => apply_native_read(state, event),
        SessionEvent::CatalogUpdated {
            target,
            event_id,
            new_key,
        } => apply_catalog_updated(state, &target, &event_id, new_key),
        SessionEvent::Deactivate {
            target,
            event_id,
            key,
        } => apply_deactivate(state, &target, &event_id, &key),
        SessionEvent::SetReentryArmed {
            target,
            event_id,
            key,
            armed,
        } => apply_set_reentry(state, &target, &event_id, &key, armed),
    }
}

fn apply_recommendation(
    state: &mut SessionState,
    target: &SessionRef,
    event_id: &str,
    key: &SkillKey,
    turn_seq: u64,
    explicit_reask: bool,
) -> TransitionOutcome {
    if !can_admit(state, target, event_id) || !key.is_valid() {
        return TransitionOutcome::NoOp;
    }
    if should_suppress_reentry(state, key, turn_seq, explicit_reask) != SuppressionDecision::Allow {
        return TransitionOutcome::NoOp;
    }
    let generation = state.session_ref.generation;
    let entry = state
        .bindings
        .entry(map_key(key))
        .or_insert_with(|| BindingRecord::fresh(key.clone(), generation));
    if entry.generation != generation || entry.key != *key {
        *entry = BindingRecord::fresh(key.clone(), generation);
    }
    entry.status = BindingStatus::Recommended;
    entry.reentry_armed = false;
    entry.rec_count = entry.rec_count.saturating_add(1);
    entry.last_recommended_turn = Some(turn_seq);
    state.seen_events.insert(event_id.to_string());
    TransitionOutcome::Applied
}

fn pending_slot_valid(state: &SessionState, key: &SkillKey, slot: &PendingSlot) -> bool {
    let tool_ok = match slot.channel {
        DeliveryChannel::Native => slot.tool_id.as_deref().is_some_and(|t| {
            !t.is_empty()
                && !state
                    .pending_native_origins
                    .contains(&(slot.generation, t.to_string()))
        }),
        DeliveryChannel::Mcp | DeliveryChannel::Cli => true,
    };
    slot.invocation_id != 0
        && slot.generation == state.session_ref.generation
        && slot.version_hash == key.version_hash
        && !state.seen_invocations.contains(&slot.invocation_id)
        && tool_ok
}

fn binding_blocks_request(existing: &BindingRecord, generation: u64, key: &SkillKey) -> bool {
    let same = existing.generation == generation && existing.key == *key;
    same && matches!(
        existing.status,
        BindingStatus::Delivered | BindingStatus::LoadPending(_)
    )
}

fn apply_request_load(
    state: &mut SessionState,
    target: &SessionRef,
    event_id: &str,
    key: &SkillKey,
    slot: PendingSlot,
) -> TransitionOutcome {
    if !can_admit(state, target, event_id)
        || !key.is_valid()
        || !pending_slot_valid(state, key, &slot)
    {
        return TransitionOutcome::NoOp;
    }
    let mk = map_key(key);
    let generation = state.session_ref.generation;
    if state
        .bindings
        .get(&mk)
        .is_some_and(|b| binding_blocks_request(b, generation, key))
    {
        return TransitionOutcome::NoOp;
    }
    let inv = slot.invocation_id;
    let native_origin = (slot.channel == DeliveryChannel::Native)
        .then(|| slot.tool_id.clone())
        .flatten();
    let mut fresh = BindingRecord::fresh(key.clone(), generation);
    fresh.status = BindingStatus::LoadPending(slot);
    state.bindings.insert(mk, fresh);
    state.seen_invocations.insert(inv);
    if let Some(tool_id) = native_origin {
        state.pending_native_origins.insert((generation, tool_id));
    }
    state.seen_events.insert(event_id.to_string());
    TransitionOutcome::Applied
}

fn payload_matches_slot(slot: &PendingSlot, payload: &TerminalPayload) -> bool {
    match payload {
        TerminalPayload::FullSuccess {
            digest,
            bytes,
            receipt_ts_ms,
            whole_untransformed,
        } => {
            slot.whole_file
                && *whole_untransformed
                && *digest == slot.expected_digest
                && *bytes == slot.expected_bytes
                && (0..=slot.deadline_ms).contains(receipt_ts_ms)
        }
        TerminalPayload::Partial { reason } | TerminalPayload::Failed { reason } => {
            !reason.is_empty()
        }
        TerminalPayload::TimedOut { sampled_ms } => *sampled_ms > slot.deadline_ms,
    }
}

fn slot_matches_report(
    slot: &PendingSlot,
    key: &SkillKey,
    invocation_id: u64,
    channel: DeliveryChannel,
) -> bool {
    slot.invocation_id == invocation_id
        && slot.channel == channel
        && slot.version_hash == key.version_hash
}

fn commit_terminal_entry(
    entry: &mut BindingRecord,
    channel: DeliveryChannel,
    payload: TerminalPayload,
) {
    if let TerminalPayload::FullSuccess { receipt_ts_ms, .. } = payload {
        entry.status = BindingStatus::Delivered;
        entry.delivered_via = Some(channel);
        entry.delivered_at_ms = Some(receipt_ts_ms);
    } else {
        entry.status = BindingStatus::LoadUnknown;
        entry.delivered_via = None;
        entry.delivered_at_ms = None;
    }
}

fn apply_load_terminal(state: &mut SessionState, event: SessionEvent) -> TransitionOutcome {
    let SessionEvent::LoadTerminal {
        target,
        event_id,
        key,
        invocation_id,
        channel,
        payload,
    } = event
    else {
        return TransitionOutcome::NoOp;
    };
    if !can_admit(state, &target, &event_id) || !key.is_valid() {
        return TransitionOutcome::NoOp;
    }
    let generation = state.session_ref.generation;
    let Some(entry) = state.bindings.get_mut(&map_key(&key)) else {
        return TransitionOutcome::NoOp;
    };
    let BindingStatus::LoadPending(slot) = &entry.status else {
        return TransitionOutcome::NoOp;
    };
    let matched = entry.generation == generation
        && entry.key == key
        && slot_matches_report(slot, &key, invocation_id, channel)
        && payload_matches_slot(slot, &payload);
    if !matched {
        return TransitionOutcome::NoOp;
    }
    commit_terminal_entry(entry, channel, payload);
    state.seen_events.insert(event_id);
    TransitionOutcome::Applied
}

fn native_evidence_valid(
    tool_id: &str,
    digest: &str,
    bytes: u64,
    receipt_ts_ms: i64,
    whole_untransformed: bool,
) -> bool {
    whole_untransformed
        && !tool_id.is_empty()
        && !digest.is_empty()
        && bytes > 0
        && receipt_ts_ms >= 0
}

fn native_entry_state_ok(entry: &BindingRecord, generation: u64, key: &SkillKey) -> bool {
    entry.generation == generation
        && entry.key == *key
        && !matches!(entry.status, BindingStatus::LoadPending(_))
}

fn apply_native_read(state: &mut SessionState, event: SessionEvent) -> TransitionOutcome {
    let SessionEvent::NativeReadObserved {
        target,
        event_id,
        key,
        tool_id,
        digest,
        bytes,
        receipt_ts_ms,
        whole_untransformed,
    } = event
    else {
        return TransitionOutcome::NoOp;
    };
    let generation = state.session_ref.generation;
    let ok_ev = native_evidence_valid(&tool_id, &digest, bytes, receipt_ts_ms, whole_untransformed);
    let ok_origin = !state
        .pending_native_origins
        .contains(&(generation, tool_id));
    if !can_admit(state, &target, &event_id) || !key.is_valid() || !ok_ev || !ok_origin {
        return TransitionOutcome::NoOp;
    }
    let Some(entry) = state.bindings.get_mut(&map_key(&key)) else {
        return TransitionOutcome::NoOp;
    };
    if !native_entry_state_ok(entry, generation, &key) {
        return TransitionOutcome::NoOp;
    }
    if entry.status == BindingStatus::Delivered {
        state.seen_events.insert(event_id);
        return TransitionOutcome::NoOp;
    }
    entry.status = BindingStatus::Delivered;
    entry.delivered_via = Some(DeliveryChannel::Native);
    entry.delivered_at_ms = Some(receipt_ts_ms);
    state.seen_events.insert(event_id);
    TransitionOutcome::Applied
}

fn apply_catalog_updated(
    state: &mut SessionState,
    target: &SessionRef,
    event_id: &str,
    new_key: SkillKey,
) -> TransitionOutcome {
    if !can_admit(state, target, event_id) || !new_key.is_valid() {
        return TransitionOutcome::NoOp;
    }
    let mk = map_key(&new_key);
    let generation = state.session_ref.generation;
    let Some(entry) = state.bindings.get_mut(&mk) else {
        state
            .bindings
            .insert(mk, BindingRecord::fresh(new_key, generation));
        state.seen_events.insert(event_id.to_string());
        return TransitionOutcome::Applied;
    };
    if entry.key == new_key {
        state.seen_events.insert(event_id.to_string());
        return TransitionOutcome::NoOp;
    }
    let next_status = if entry.status == BindingStatus::Fresh {
        BindingStatus::Fresh
    } else {
        BindingStatus::Deactivated
    };
    let mut updated = BindingRecord::fresh(new_key, generation);
    updated.status = next_status;
    *entry = updated;
    state.seen_events.insert(event_id.to_string());
    TransitionOutcome::Applied
}

fn apply_deactivate(
    state: &mut SessionState,
    target: &SessionRef,
    event_id: &str,
    key: &SkillKey,
) -> TransitionOutcome {
    if !can_admit(state, target, event_id) || !key.is_valid() {
        return TransitionOutcome::NoOp;
    }
    let Some(entry) = state.bindings.get_mut(&map_key(key)) else {
        return TransitionOutcome::NoOp;
    };
    if entry.generation != state.session_ref.generation || entry.key != *key {
        return TransitionOutcome::NoOp;
    }
    entry.status = BindingStatus::Deactivated;
    entry.delivered_via = None;
    entry.delivered_at_ms = None;
    entry.reentry_armed = false;
    state.seen_events.insert(event_id.to_string());
    TransitionOutcome::Applied
}

fn apply_set_reentry(
    state: &mut SessionState,
    target: &SessionRef,
    event_id: &str,
    key: &SkillKey,
    armed: bool,
) -> TransitionOutcome {
    if !can_admit(state, target, event_id) || !key.is_valid() {
        return TransitionOutcome::NoOp;
    }
    let Some(entry) = state.bindings.get_mut(&map_key(key)) else {
        return TransitionOutcome::NoOp;
    };
    if entry.generation != state.session_ref.generation
        || entry.key != *key
        || entry.status != BindingStatus::Recommended
    {
        return TransitionOutcome::NoOp;
    }
    entry.reentry_armed = armed;
    state.seen_events.insert(event_id.to_string());
    TransitionOutcome::Applied
}

/// Permanently tombstones `state` so no future event can revive it (`THM-SM-07`).
pub fn retire_session(state: &mut SessionState) {
    state.retired = true;
    state.bindings.clear();
    state.seen_events.clear();
    state.seen_invocations.clear();
    state.pending_native_origins.clear();
}

/// Advances generation by 1, preserving `Fresh` bindings and marking others `Deactivated`
/// (`THM-SM-06`, `THM-SM-12`).
pub fn compact_generation(state: &mut SessionState) -> TransitionOutcome {
    if state.retired {
        return TransitionOutcome::NoOp;
    }
    let next_gen = state.session_ref.generation.saturating_add(1);
    state.session_ref.generation = next_gen;
    for entry in state.bindings.values_mut() {
        let next_status = if entry.status == BindingStatus::Fresh {
            BindingStatus::Fresh
        } else {
            BindingStatus::Deactivated
        };
        let mut reset = BindingRecord::fresh(entry.key.clone(), next_gen);
        reset.status = next_status;
        *entry = reset;
    }
    state.seen_invocations.clear();
    state.pending_native_origins.clear();
    TransitionOutcome::Applied
}

/// Forks a fresh child session at generation 1 without mutating `parent` (`THM-SM-08`).
pub fn fork_session(parent: &SessionState, child_id: &str) -> Option<SessionState> {
    if parent.retired || child_id.is_empty() {
        return None;
    }
    if parent.session_ref.child_id.as_deref() == Some(child_id) {
        return None;
    }
    let child_ref = SessionRef::child(
        parent.session_ref.scope.clone(),
        parent.session_ref.session_id.clone(),
        child_id,
    );
    let mut child = SessionState::new(child_ref);
    child.parent_id = Some(parent.session_ref.identity());
    child.cooldown_turns = parent.cooldown_turns;
    Some(child)
}
