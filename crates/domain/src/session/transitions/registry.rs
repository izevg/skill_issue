//! `SessionRegistry` lifecycle, tombstones, replay watermark, invalidation, and catalog updates.

use std::collections::{BTreeMap, BTreeSet};

use super::super::model::{
    ActiveCatalog, BindingRecord, BindingStatus, EventReceipt, HostIdentity, NativeOriginKey,
    PRUNE_HORIZON_MS, PendingNativeOrigin, SessionKey, SessionRef, SessionState, TransitionOutcome,
    TurnReservation,
};
use crate::DomainError;
use crate::governor::touch_set::invalidate_focus;

fn matches_fork_scope(parent: &SessionRef, child: &SessionRef) -> bool {
    child.generation == 1
        && matches!(child.key.host, HostIdentity::Child(_))
        && child.key.harness == parent.key.harness
        && child.scope == parent.scope
}

/// Authoritative pure registry holding namespaced sessions, tombstones, catalog, and receipts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionRegistry {
    /// Live sessions keyed by namespaced `(harness, host)`.
    pub sessions: BTreeMap<SessionKey, SessionState>,
    /// Permanent tombstones preventing revival of retired roots or children.
    pub tombstones: BTreeSet<SessionKey>,
    /// Applied typed receipts with authenticated event timestamps.
    pub receipts: BTreeMap<(SessionKey, EventReceipt), i64>,
    /// Generation-scoped turn reservations.
    pub reservations: BTreeMap<(SessionKey, u64, String), TurnReservation>,
    /// Authoritative active catalog snapshot.
    pub catalog: ActiveCatalog,
    /// Retained native pending origins fenced across timeout/failure.
    pub pending_native_origins: BTreeMap<NativeOriginKey, PendingNativeOrigin>,
}

impl SessionRegistry {
    /// Creates an empty registry initialized with `catalog`.
    pub fn new(catalog: ActiveCatalog) -> Self {
        Self {
            catalog,
            ..Self::default()
        }
    }

    pub(crate) fn can_admit(
        &self,
        target: &SessionRef,
        receipt: &EventReceipt,
        event_ts_ms: i64,
    ) -> bool {
        if self.tombstones.contains(&target.key) || event_ts_ms < 0 {
            return false;
        }
        let Some(session) = self.sessions.get(&target.key) else {
            return false;
        };
        session.session_ref == *target
            && event_ts_ms > session.watermark_ms
            && !self
                .receipts
                .contains_key(&(target.key.clone(), receipt.clone()))
    }

    pub(crate) fn record_receipt(&mut self, key: &SessionKey, receipt: EventReceipt, ts: i64) {
        self.receipts.insert((key.clone(), receipt), ts);
    }

    /// Starts a live non-retired root session at generation 1.
    pub fn start_session(
        &mut self,
        target: SessionRef,
        receipt: EventReceipt,
        event_ts_ms: i64,
    ) -> Result<TransitionOutcome, DomainError> {
        let state = SessionState::new(target.clone())?;
        if !matches!(target.key.host, HostIdentity::Root(_))
            || !matches!(&receipt, EventReceipt::Start { source_id } if !source_id.is_empty())
            || event_ts_ms < 0
            || target.generation != 1
            || self.tombstones.contains(&target.key)
            || self.sessions.contains_key(&target.key)
            || self
                .receipts
                .contains_key(&(target.key.clone(), receipt.clone()))
        {
            return Ok(TransitionOutcome::NoOp);
        }
        let key = target.key.clone();
        self.sessions.insert(key.clone(), state);
        self.record_receipt(&key, receipt, event_ts_ms);
        Ok(TransitionOutcome::Applied)
    }

    /// Forks a fresh child session without mutating parent or reviving retired keys (`THM-SM-08`).
    pub fn fork_session(
        &mut self,
        parent: &SessionRef,
        child: SessionRef,
        receipt: EventReceipt,
        event_ts_ms: i64,
    ) -> TransitionOutcome {
        let Ok(mut child_state) = SessionState::new(child.clone()) else {
            return TransitionOutcome::NoOp;
        };
        let expected_receipt = EventReceipt::Fork {
            generation: parent.generation,
            child: child.key.clone(),
        };
        if !matches_fork_scope(parent, &child)
            || receipt != expected_receipt
            || !self.can_admit(parent, &receipt, event_ts_ms)
            || self.tombstones.contains(&child.key)
            || self.sessions.contains_key(&child.key)
        {
            return TransitionOutcome::NoOp;
        }
        child_state.parent_key = Some(parent.key.clone());
        self.sessions.insert(child.key, child_state);
        self.record_receipt(&parent.key, receipt, event_ts_ms);
        TransitionOutcome::Applied
    }

    /// Permanently retires `target` and records a tombstone preventing revival (`THM-SM-07`).
    pub fn retire_session(
        &mut self,
        target: &SessionRef,
        receipt: EventReceipt,
        event_ts_ms: i64,
    ) -> TransitionOutcome {
        let expected_receipt = matches!(&receipt, EventReceipt::Retire { generation, source_id }
            if *generation == target.generation && !source_id.is_empty());
        if !expected_receipt || !self.can_admit(target, &receipt, event_ts_ms) {
            return TransitionOutcome::NoOp;
        }
        let key = target.key.clone();
        self.sessions.remove(&key);
        self.tombstones.insert(key.clone());
        self.receipts.retain(|(k, _), _| k != &key);
        self.reservations.retain(|(k, _, _), _| k != &key);
        TransitionOutcome::Applied
    }

    /// Authenticated, deduplicated generation invalidation using checked increment (`THM-SM-06`, `12`).
    pub fn compact_generation(
        &mut self,
        target: &SessionRef,
        expected_gen: u64,
        receipt: EventReceipt,
        event_ts_ms: i64,
    ) -> Result<TransitionOutcome, DomainError> {
        let expected_receipt = matches!(&receipt, EventReceipt::Invalidate { generation, source_id }
            if *generation == expected_gen && !source_id.is_empty());
        if !expected_receipt
            || target.generation != expected_gen
            || !self.can_admit(target, &receipt, event_ts_ms)
        {
            return Ok(TransitionOutcome::NoOp);
        }
        let Some(session) = self.sessions.get_mut(&target.key) else {
            return Ok(TransitionOutcome::NoOp);
        };
        let next_gen = session
            .session_ref
            .generation
            .checked_add(1)
            .ok_or(DomainError::Overflow("session_generation"))?;
        session.session_ref.generation = next_gen;
        session.next_turn_seq = 1;
        session.last_applied_turn_seq = 0;
        session.latest_prompt_ts_ms = -1;
        session.touch_focus = invalidate_focus(session.touch_focus);
        for entry in session.bindings.values_mut() {
            let next_status = if entry.status == BindingStatus::Fresh {
                BindingStatus::Fresh
            } else {
                BindingStatus::Deactivated
            };
            let mut reset = BindingRecord::fresh(entry.key.clone(), next_gen);
            reset.status = next_status;
            *entry = reset;
        }
        self.reservations
            .retain(|(key, generation, _), _| key != &target.key || *generation != expected_gen);
        self.record_receipt(&target.key, receipt, event_ts_ms);
        Ok(TransitionOutcome::Applied)
    }

    /// Advances `watermark_ms` inclusively and prunes receipts/reservations at or below cutoff.
    pub fn prune_before(&mut self, now_ms: i64) {
        let cut = now_ms.saturating_sub(PRUNE_HORIZON_MS);
        for session in self.sessions.values_mut() {
            session.watermark_ms = session.watermark_ms.max(cut);
        }
        let watermarks: BTreeMap<SessionKey, i64> = self
            .sessions
            .iter()
            .map(|(k, s)| (k.clone(), s.watermark_ms))
            .collect();
        self.receipts
            .retain(|(k, _), ts| watermarks.get(k).is_some_and(|w| *ts > *w));
        self.reservations
            .retain(|(k, _, _), r| watermarks.get(k).is_some_and(|w| r.event_ts_ms > *w));
    }

    /// Applies an atomic catalog replacement only when exact `expected_revision` and pre-image match.
    pub fn apply_catalog_updated(
        &mut self,
        expected_revision: u64,
        expected_preimage: &ActiveCatalog,
        new_catalog: ActiveCatalog,
    ) -> TransitionOutcome {
        let valid_rev = self.catalog.revision == expected_revision
            && Some(new_catalog.revision) == expected_revision.checked_add(1)
            && self.catalog == *expected_preimage;
        if !valid_rev {
            return TransitionOutcome::NoOp;
        }
        for session in self.sessions.values_mut() {
            for (slot, entry) in session.bindings.iter_mut() {
                let old_e = self.catalog.entries.get(slot);
                let new_e = new_catalog.entries.get(slot);
                if old_e != new_e {
                    let next_key = new_e.map_or_else(|| entry.key.clone(), |e| e.key.clone());
                    let next_status = if entry.status == BindingStatus::Fresh {
                        BindingStatus::Fresh
                    } else {
                        BindingStatus::Deactivated
                    };
                    let mut updated =
                        BindingRecord::fresh(next_key, session.session_ref.generation);
                    updated.status = next_status;
                    updated.applied_seq_floor = entry.applied_seq_floor;
                    *entry = updated;
                }
            }
        }
        self.catalog = new_catalog;
        TransitionOutcome::Applied
    }
}
