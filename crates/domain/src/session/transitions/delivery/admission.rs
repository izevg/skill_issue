//! Admission and replay identity for the session request ledger.
use super::{
    BindingRecord, BindingStatus, DeliveryChannel, EventReceipt, PendingSlot, SessionRef,
    SessionRegistry, SkillKey, TerminalPayload, TerminalReport, TransitionOutcome,
    catalog_matches_slot, native_origin_key,
};
use crate::session::{PendingNativeOrigin, valid_event_time};

/// Transaction result for a bound canonical file read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStageOutcome {
    /// A new pending slot was committed.
    Staged,
    /// An identical authenticated gateway request is still pending at its original deadline.
    OpenRequest,
    /// The active binding was already delivered.
    AlreadyDelivered,
    /// Another invocation owns the pending slot.
    PendingConflict,
    /// The verified scope or generation changed before commit.
    StaleScope,
    /// The canonical file, manifest fingerprint, or scoped winner changed.
    CatalogMismatch,
    /// The request receipt was already committed.
    DuplicateReceipt,
}

fn request(generation: u64, invocation_id: u64) -> EventReceipt {
    EventReceipt::RequestLoad {
        generation,
        invocation_id,
    }
}

fn open_gateway_slot(existing: &PendingSlot, candidate: &PendingSlot, now_ms: i64) -> bool {
    existing.channel == DeliveryChannel::Mcp
        && existing.tool_id.is_some()
        && existing.deadline_ms >= now_ms
        && existing == candidate
}

fn terminal_time_matches(rep: &TerminalReport<'_>, stamp: i64, event_ms: i64) -> bool {
    if stamp > event_ms || (rep.mcp_tool_id.is_some() && stamp != event_ms) {
        return false;
    }
    let TerminalPayload::FullSuccess { receipt_ts_ms, .. } = rep.payload else {
        return true;
    };
    receipt_ts_ms > 0 && receipt_ts_ms >= stamp
}

impl SessionRegistry {
    fn request_stamp(&self, target: &SessionRef, invocation_id: u64) -> Option<(u64, i64)> {
        let key = |generation| (target.key.clone(), request(generation, invocation_id));
        let ((_, EventReceipt::RequestLoad { generation, .. }), stamp) =
            self.receipts.range(key(0)..=key(u64::MAX)).next()?
        else {
            return None;
        };
        Some((*generation, *stamp))
    }

    pub(super) fn mcp_terminal_current(
        &self,
        rep: &TerminalReport<'_>,
        event_ms: i64,
        now_ms: i64,
    ) -> bool {
        if rep.channel != DeliveryChannel::Mcp
            || matches!(rep.payload, TerminalPayload::TimedOut { .. })
        {
            return true;
        }
        let Some((generation, stamp)) = self.request_stamp(rep.target, rep.invocation_id) else {
            return false;
        };
        generation == rep.target.generation
            && self.load_session(rep.target, stamp, now_ms).is_some()
            && terminal_time_matches(rep, stamp, event_ms)
    }

    fn load_session(
        &self,
        target: &SessionRef,
        at: i64,
        now: i64,
    ) -> Option<&crate::session::SessionState> {
        let session = self.sessions.get(&target.key)?;
        (session.session_ref() == target
            && at >= session.created_at_ms.max(session.generation_floor_ms)
            && at > session.watermark_ms
            && valid_event_time(at, now)
            && !self.tombstones.contains(&target.key))
        .then_some(session)
    }

    fn request_conflict(
        &self,
        target: &SessionRef,
        key: &SkillKey,
        slot: &PendingSlot,
        event_ts_ms: i64,
        now_ms: i64,
    ) -> Option<LoadStageOutcome> {
        let Some(session) = self.load_session(target, event_ts_ms, now_ms) else {
            return Some(LoadStageOutcome::StaleScope);
        };
        let binding = session
            .bindings
            .get(&key.slot_id())
            .filter(|b| b.key == *key && b.generation == target.generation);
        let status = binding.map(|b| &b.status);
        if let Some(previous) = self.request_stamp(target, slot.invocation_id) {
            let open = previous == (target.generation, event_ts_ms)
                && matches!(status,
                Some(BindingStatus::LoadPending(current)) if open_gateway_slot(current,slot,now_ms));
            return Some(if open {
                LoadStageOutcome::OpenRequest
            } else {
                LoadStageOutcome::DuplicateReceipt
            });
        }
        match status {
            Some(BindingStatus::Delivered) => Some(LoadStageOutcome::AlreadyDelivered),
            Some(BindingStatus::LoadPending(_)) => Some(LoadStageOutcome::PendingConflict),
            _ => None,
        }
    }

    /// A retry never stages a second time or replaces the original deadline.
    pub fn request_load(
        &mut self,
        target: &SessionRef,
        key: &SkillKey,
        slot: PendingSlot,
        event_ts_ms: i64,
        now_ms: i64,
    ) -> TransitionOutcome {
        if self.stage_load(target, key, slot, event_ts_ms, now_ms) == LoadStageOutcome::Staged {
            TransitionOutcome::Applied
        } else {
            TransitionOutcome::NoOp
        }
    }

    /// The adapter uses the same transition with its detailed admission outcome.
    pub fn stage_load(
        &mut self,
        target: &SessionRef,
        key: &SkillKey,
        slot: PendingSlot,
        event_ts_ms: i64,
        now_ms: i64,
    ) -> LoadStageOutcome {
        if let Some(outcome) = self.request_conflict(target, key, &slot, event_ts_ms, now_ms) {
            return outcome;
        }
        if !key.is_valid() || !catalog_matches_slot(&self.catalog, target, key, &slot, now_ms) {
            return LoadStageOutcome::CatalogMismatch;
        }
        let native_key = native_origin_key(target, &slot);
        if slot.channel == DeliveryChannel::Native
            && native_key
                .as_ref()
                .is_none_or(|nk| self.pending_native_origins.contains_key(nk))
        {
            return LoadStageOutcome::PendingConflict;
        }
        let Some(session) = self.sessions.get_mut(&target.key) else {
            return LoadStageOutcome::StaleScope;
        };
        let receipt = request(target.generation, slot.invocation_id);
        let inv = slot.invocation_id;
        let mut record = BindingRecord::fresh(key.clone(), target.generation);
        if let Some(previous) = session.bindings.get(&key.slot_id()) {
            record.applied_seq_floor = previous.applied_seq_floor;
            record.score = previous.score;
            record.last_reason = previous.last_reason;
        }
        record.status = BindingStatus::LoadPending(slot);
        session.bindings.insert(key.slot_id(), record);
        session.last_activity_ms = session.last_activity_ms.max(now_ms);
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
        LoadStageOutcome::Staged
    }
}
