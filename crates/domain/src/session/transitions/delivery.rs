//! Load request staging and witness-gated terminal/native delivery (`THM-SM-02`, `09`, `10`).

use super::super::model::{
    ActiveCatalog, BindingRecord, BindingStatus, DeliveryChannel, EventReceipt, NativeOriginKey,
    PendingNativeOrigin, PendingSlot, SessionRef, SkillKey, TerminalClass, TerminalPayload,
    TransitionOutcome,
};
use super::registry::SessionRegistry;
use crate::governor::read_guard::{NativeOrigin, VerifiedNativeReadWitness};

/// Correlated terminal load report with optional proof-carrying native witness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalReport<'a> {
    /// Target session reference.
    pub target: &'a SessionRef,
    /// Target scoped skill key.
    pub key: &'a SkillKey,
    /// Matching invocation ID.
    pub invocation_id: u64,
    /// Matching delivery channel.
    pub channel: DeliveryChannel,
    /// Terminal payload evidence.
    pub payload: TerminalPayload,
    /// Mandatory proof-carrying witness for `DeliveryChannel::Native` `FullSuccess`.
    pub native_witness: Option<&'a VerifiedNativeReadWitness>,
}

fn slot_matches_report(slot: &PendingSlot, rep: &TerminalReport<'_>) -> bool {
    slot.invocation_id == rep.invocation_id
        && slot.channel == rep.channel
        && slot.version_hash == rep.key.version_hash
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

fn native_witness_matches_slot(slot: &PendingSlot, report: &TerminalReport<'_>) -> bool {
    if slot.channel != DeliveryChannel::Native {
        return true;
    }
    let TerminalPayload::FullSuccess { receipt_ts_ms, .. } = &report.payload else {
        return false;
    };
    report.native_witness.is_some_and(|w| {
        w.origin() == NativeOrigin::PendingLoad
            && slot.tool_id.as_deref() == Some(w.tool_id())
            && w.matches_receipt(report.target, report.key, *receipt_ts_ms)
            && w.utf8_bytes() == slot.expected_bytes
            && w.digest() == slot.expected_digest
    })
}

fn catalog_matches_slot(
    catalog: &ActiveCatalog,
    target: &SessionRef,
    key: &SkillKey,
    slot: &PendingSlot,
) -> bool {
    catalog.entries.get(&key.slot_id()).is_some_and(|cat| {
        cat.available
            && cat.key == *key
            && slot.invocation_id != 0
            && slot.generation == target.generation
            && slot.version_hash == key.version_hash
            && slot.expected_digest == cat.digest
            && slot.expected_bytes == cat.bytes
    })
}

fn native_origin_key(target: &SessionRef, slot: &PendingSlot) -> Option<NativeOriginKey> {
    if slot.channel != DeliveryChannel::Native {
        return None;
    }
    let tool_id = slot.tool_id.clone()?;
    Some(NativeOriginKey {
        session: target.key.clone(),
        generation: target.generation,
        tool_id,
    })
}

fn binding_blocks_request(existing: &BindingRecord, target: &SessionRef, key: &SkillKey) -> bool {
    existing.generation == target.generation
        && existing.key == *key
        && matches!(
            existing.status,
            BindingStatus::Delivered | BindingStatus::LoadPending(_)
        )
}

fn catalog_matches_witness(
    catalog: &ActiveCatalog,
    key: &SkillKey,
    witness: &VerifiedNativeReadWitness,
) -> bool {
    catalog.entries.get(&key.slot_id()).is_some_and(|cat| {
        cat.available
            && cat.key == *key
            && witness.catalog_version() == key.version_hash
            && witness.utf8_bytes() == cat.bytes
            && witness.digest() == cat.digest
    })
}

fn apply_terminal_fields(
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

fn terminal_checks_pass(
    entry: &BindingRecord,
    slot: &PendingSlot,
    rep: &TerminalReport<'_>,
    term_class: TerminalClass,
    origin_open: bool,
) -> bool {
    let witness_ok =
        term_class != TerminalClass::FullSuccess || native_witness_matches_slot(slot, rep);
    entry.generation == rep.target.generation
        && entry.key == *rep.key
        && slot_matches_report(slot, rep)
        && payload_matches_slot(slot, &rep.payload)
        && witness_ok
        && origin_open
}

fn catalog_available_for(catalog: &ActiveCatalog, key: &SkillKey) -> bool {
    catalog
        .entries
        .get(&key.slot_id())
        .is_some_and(|cat| cat.available && cat.key == *key)
}

impl SessionRegistry {
    /// Stages a load request ONLY when `key` matches the authoritative `ActiveCatalog`.
    pub fn request_load(
        &mut self,
        target: &SessionRef,
        key: &SkillKey,
        slot: PendingSlot,
        event_ts_ms: i64,
    ) -> TransitionOutcome {
        let receipt = EventReceipt::RequestLoad {
            generation: target.generation,
            invocation_id: slot.invocation_id,
        };
        if !self.can_admit(target, &receipt, event_ts_ms)
            || !key.is_valid()
            || !catalog_matches_slot(&self.catalog, target, key, &slot)
        {
            return TransitionOutcome::NoOp;
        }
        let native_key = native_origin_key(target, &slot);
        let native_blocked = slot.channel == DeliveryChannel::Native
            && native_key
                .as_ref()
                .is_none_or(|nk| self.pending_native_origins.contains_key(nk));
        if native_blocked {
            return TransitionOutcome::NoOp;
        }
        let Some(session) = self.sessions.get_mut(&target.key) else {
            return TransitionOutcome::NoOp;
        };
        if session
            .bindings
            .get(&key.slot_id())
            .is_some_and(|b| binding_blocks_request(b, target, key))
        {
            return TransitionOutcome::NoOp;
        }
        let inv = slot.invocation_id;
        let mut record = BindingRecord::fresh(key.clone(), target.generation);
        if let Some(previous) = session.bindings.get(&key.slot_id()) {
            record.applied_seq_floor = previous.applied_seq_floor;
            record.score = previous.score;
        }
        record.status = BindingStatus::LoadPending(slot);
        session.bindings.insert(key.slot_id(), record);
        if let Some(nk) = native_key {
            self.pending_native_origins.insert(
                nk,
                PendingNativeOrigin {
                    invocation_id: inv,
                    terminal: None,
                },
            );
        }
        self.record_receipt(&target.key, receipt, event_ts_ms);
        TransitionOutcome::Applied
    }

    /// Commits a correlated terminal load report; retains native origin across timeout/failure.
    pub fn apply_load_terminal(
        &mut self,
        rep: TerminalReport<'_>,
        event_ts_ms: i64,
    ) -> TransitionOutcome {
        let term_class = rep.payload.class();
        let receipt = EventReceipt::LoadTerminal {
            generation: rep.target.generation,
            invocation_id: rep.invocation_id,
            class: term_class,
        };
        if !self.can_admit(rep.target, &receipt, event_ts_ms)
            || !catalog_available_for(&self.catalog, rep.key)
            || !self.native_terminal_evidence_current(&rep, event_ts_ms)
        {
            return TransitionOutcome::NoOp;
        }
        let Some(entry) = self
            .sessions
            .get_mut(&rep.target.key)
            .and_then(|s| s.bindings.get_mut(&rep.key.slot_id()))
        else {
            return TransitionOutcome::NoOp;
        };
        let BindingStatus::LoadPending(slot) = &entry.status else {
            return TransitionOutcome::NoOp;
        };
        let native_key = native_origin_key(rep.target, slot);
        let origin_open = native_key.as_ref().is_none_or(|nk| {
            self.pending_native_origins
                .get(nk)
                .is_some_and(|o| o.terminal.is_none() && o.invocation_id == rep.invocation_id)
        });
        if !terminal_checks_pass(entry, slot, &rep, term_class, origin_open) {
            return TransitionOutcome::NoOp;
        }
        apply_terminal_fields(entry, rep.channel, rep.payload);
        if let Some(nk) = native_key
            && let Some(origin) = self.pending_native_origins.get_mut(&nk)
        {
            origin.terminal = Some(term_class);
        }
        self.record_receipt(&rep.target.key, receipt, event_ts_ms);
        TransitionOutcome::Applied
    }

    fn native_terminal_evidence_current(&self, rep: &TerminalReport<'_>, event_ts_ms: i64) -> bool {
        let TerminalPayload::FullSuccess { receipt_ts_ms, .. } = rep.payload else {
            return true;
        };
        rep.channel != DeliveryChannel::Native
            || rep.native_witness.is_some_and(|w| {
                self.native_receipt_current(rep.target, rep.key, w, receipt_ts_ms, event_ts_ms)
            })
    }

    fn native_receipt_current(
        &self,
        target: &SessionRef,
        key: &SkillKey,
        witness: &VerifiedNativeReadWitness,
        receipt_ts_ms: i64,
        event_ts_ms: i64,
    ) -> bool {
        witness.matches_receipt(target, key, receipt_ts_ms)
            && receipt_ts_ms <= event_ts_ms
            && self
                .sessions
                .get(&target.key)
                .is_some_and(|s| receipt_ts_ms > s.watermark_ms)
            && catalog_matches_witness(&self.catalog, key, witness)
    }

    /// Commits an unsolicited native full read gated by a proof-carrying witness (`THM-RG-02`).
    pub fn apply_native_read(
        &mut self,
        target: &SessionRef,
        key: &SkillKey,
        witness: &VerifiedNativeReadWitness,
        receipt_ts_ms: i64,
        event_ts_ms: i64,
    ) -> TransitionOutcome {
        let receipt = EventReceipt::NativeRead {
            generation: target.generation,
            tool_id: witness.tool_id().to_string(),
        };
        let origin_key = NativeOriginKey {
            session: target.key.clone(),
            generation: target.generation,
            tool_id: witness.tool_id().to_string(),
        };
        let eligible = witness.origin() == NativeOrigin::Unsolicited
            && !self.pending_native_origins.contains_key(&origin_key)
            && self.can_admit(target, &receipt, event_ts_ms)
            && self.native_receipt_current(target, key, witness, receipt_ts_ms, event_ts_ms);
        if !eligible {
            return TransitionOutcome::NoOp;
        }
        let Some(session) = self.sessions.get_mut(&target.key) else {
            return TransitionOutcome::NoOp;
        };
        let already = session.bindings.get(&key.slot_id()).is_some_and(|b| {
            matches!(
                b.status,
                BindingStatus::LoadPending(_) | BindingStatus::Delivered
            )
        });
        if already {
            return TransitionOutcome::NoOp;
        }
        let entry = session
            .bindings
            .entry(key.slot_id())
            .or_insert_with(|| BindingRecord::fresh(key.clone(), target.generation));
        entry.status = BindingStatus::Delivered;
        entry.delivered_via = Some(DeliveryChannel::Native);
        entry.delivered_at_ms = Some(receipt_ts_ms);
        self.record_receipt(&target.key, receipt, event_ts_ms);
        TransitionOutcome::Applied
    }
}
