//! `SessionRegistry` lifecycle, tombstones, replay watermark, invalidation, and catalog updates.

use std::collections::{BTreeMap, BTreeSet};

use super::super::model::{
    ActiveCatalog, BindingRecord, BindingStatus, DeliveryChannel, EventReceipt, HostIdentity,
    NativeOriginKey, PRUNE_HORIZON_MS, PendingNativeOrigin, SESSION_RETIRE_TTL_MS, SessionKey,
    SessionRef, SessionState, TerminalClass, TransitionOutcome, TurnReservation, valid_event_time,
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
        now_ms: i64,
    ) -> bool {
        if self.tombstones.contains(&target.key) || !valid_event_time(event_ts_ms, now_ms) {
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
        now_ms: i64,
    ) -> Result<TransitionOutcome, DomainError> {
        let valid = matches!(&receipt, EventReceipt::Start { source_id } if !source_id.is_empty());
        if !valid {
            return Ok(TransitionOutcome::NoOp);
        }
        self.start_root_session(target, receipt, event_ts_ms, now_ms)
    }

    fn start_root_session(
        &mut self,
        target: SessionRef,
        receipt: EventReceipt,
        event_ts_ms: i64,
        now_ms: i64,
    ) -> Result<TransitionOutcome, DomainError> {
        let mut state = SessionState::new(target.clone())?;
        let admitted = matches!(target.key.host, HostIdentity::Root(_))
            && target.generation == 1
            && valid_event_time(event_ts_ms, now_ms)
            && !self.tombstones.contains(&target.key)
            && !self.sessions.contains_key(&target.key)
            && !self
                .receipts
                .contains_key(&(target.key.clone(), receipt.clone()));
        if !admitted {
            return Ok(TransitionOutcome::NoOp);
        }
        state.created_at_ms = event_ts_ms;
        state.last_activity_ms = now_ms.max(event_ts_ms);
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
        now_ms: i64,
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
            || !self.can_admit(parent, &receipt, event_ts_ms, now_ms)
            || self.tombstones.contains(&child.key)
            || self.sessions.contains_key(&child.key)
        {
            return TransitionOutcome::NoOp;
        }
        child_state.created_at_ms = event_ts_ms;
        child_state.parent_key = Some(parent.key.clone());
        child_state.last_activity_ms = now_ms.max(event_ts_ms);
        self.sessions.insert(child.key, child_state);
        self.record_receipt(&parent.key, receipt, event_ts_ms);
        TransitionOutcome::Applied
    }

    /// Permanently retires an unpinned expired session and removes session-owned origins (`M02`).
    pub fn retire_session(
        &mut self,
        target: &SessionRef,
        receipt: EventReceipt,
        event_ts_ms: i64,
        now_ms: i64,
    ) -> TransitionOutcome {
        let expected_receipt = matches!(&receipt, EventReceipt::Retire { generation, source_id }
            if *generation == target.generation && !source_id.is_empty());
        if !expected_receipt || !self.can_admit(target, &receipt, event_ts_ms, now_ms) {
            return TransitionOutcome::NoOp;
        }
        let idle_cutoff = now_ms.saturating_sub(SESSION_RETIRE_TTL_MS);
        let eligible = self
            .sessions
            .get(&target.key)
            .is_some_and(|s| !s.pinned && s.last_activity_ms <= idle_cutoff);
        if !eligible {
            return TransitionOutcome::NoOp;
        }
        let key = target.key.clone();
        self.sessions.remove(&key);
        self.tombstones.insert(key.clone());
        self.receipts.retain(|(k, _), _| k != &key);
        self.reservations.retain(|(k, _, _), _| k != &key);
        self.pending_native_origins.retain(|k, _| k.session != key);
        TransitionOutcome::Applied
    }

    /// Authenticated, deduplicated generation invalidation using checked increment (`THM-SM-06`, `12`).
    pub fn compact_generation(
        &mut self,
        target: &SessionRef,
        expected_gen: u64,
        receipt: EventReceipt,
        event_ts_ms: i64,
        now_ms: i64,
    ) -> Result<TransitionOutcome, DomainError> {
        let expected_receipt = matches!(&receipt, EventReceipt::Invalidate { generation, source_id }
            if *generation == expected_gen && !source_id.is_empty());
        if !expected_receipt {
            return Ok(TransitionOutcome::NoOp);
        }
        self.advance_generation(
            target,
            expected_gen,
            receipt,
            event_ts_ms,
            now_ms,
            BindingStatus::Deactivated,
        )
    }

    /// Resumes a root session across unverified transcript continuity, advancing generation
    /// and marking prior non-fresh bindings as `LoadUnknown` (`THM-SM-12`).
    pub fn resume_session(
        &mut self,
        target: &SessionRef,
        expected_gen: u64,
        receipt: EventReceipt,
        event_ts_ms: i64,
        now_ms: i64,
    ) -> Result<TransitionOutcome, DomainError> {
        let valid = matches!(&receipt, EventReceipt::Resume { generation, source_id }
            if *generation == expected_gen && !source_id.is_empty());
        if !valid || !matches!(target.key.host, HostIdentity::Root(_)) {
            return Ok(TransitionOutcome::NoOp);
        }
        if self.sessions.contains_key(&target.key) {
            return self.advance_generation(
                target,
                expected_gen,
                receipt,
                event_ts_ms,
                now_ms,
                BindingStatus::LoadUnknown,
            );
        }
        if expected_gen != 1 {
            return Ok(TransitionOutcome::NoOp);
        }
        self.start_root_session(target.clone(), receipt, event_ts_ms, now_ms)
    }

    fn advance_generation(
        &mut self,
        target: &SessionRef,
        expected_gen: u64,
        receipt: EventReceipt,
        event_ts_ms: i64,
        now_ms: i64,
        non_fresh_status: BindingStatus,
    ) -> Result<TransitionOutcome, DomainError> {
        if target.generation != expected_gen
            || !self.can_admit(target, &receipt, event_ts_ms, now_ms)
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
        session.restore_generation_floor(&receipt, event_ts_ms);
        session.next_turn_seq = 1;
        session.last_applied_turn_seq = 0;
        session.latest_prompt_ts_ms = -1;
        session.last_activity_ms = session.last_activity_ms.max(now_ms);
        session.touch_focus = invalidate_focus(session.touch_focus);
        for entry in session.bindings.values_mut() {
            let next_status = if entry.status == BindingStatus::Fresh {
                BindingStatus::Fresh
            } else {
                non_fresh_status.clone()
            };
            let mut reset = BindingRecord::fresh(entry.key.clone(), next_gen);
            reset.status = next_status;
            *entry = reset;
        }
        self.reservations
            .retain(|(key, generation, _), _| key != &target.key || *generation != expected_gen);
        self.pending_native_origins
            .retain(|k, _| k.session != target.key || k.generation != expected_gen);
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

    /// Applies an atomic catalog replacement only when exact `expected_revision` and pre-image
    /// match, invalidating every binding affected by per-project active winner changes (`B05`).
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
        let mut closed_origins = Vec::new();
        for (session_key, session) in &mut self.sessions {
            invalidate_session_catalog(
                session_key,
                session,
                &self.catalog,
                &new_catalog,
                &mut closed_origins,
            );
        }
        for origin_key in closed_origins {
            if let Some(origin) = self.pending_native_origins.get_mut(&origin_key)
                && origin.terminal.is_none()
            {
                origin.terminal = Some(TerminalClass::Failed);
            }
        }
        self.catalog = new_catalog;
        TransitionOutcome::Applied
    }
}

fn invalidate_session_catalog(
    session_key: &SessionKey,
    session: &mut SessionState,
    old_catalog: &ActiveCatalog,
    new_catalog: &ActiveCatalog,
    closed_origins: &mut Vec<NativeOriginKey>,
) {
    let project = &session.session_ref.scope.project_root;
    let old_winners = old_catalog.winners_for_project(project);
    let new_winners = new_catalog.winners_for_project(project);
    let generation = session.session_ref.generation;
    for (slot, entry) in &mut session.bindings {
        let skill_id = entry.key.skill_id.as_str();
        let old_w = old_winners.get(skill_id).copied();
        let new_w = new_winners.get(skill_id).copied();
        let old_e = old_catalog.entries.get(slot);
        let new_e = new_catalog.entries.get(slot);
        if old_w == new_w && old_e == new_e {
            continue;
        }
        if let BindingStatus::LoadPending(pending) = &entry.status
            && pending.channel == DeliveryChannel::Native
            && let Some(tool_id) = &pending.tool_id
        {
            closed_origins.push(NativeOriginKey {
                session: session_key.clone(),
                generation: pending.generation,
                tool_id: tool_id.clone(),
            });
        }
        let next_key = new_e.map_or_else(|| entry.key.clone(), |e| e.key.clone());
        let next_status = if entry.status == BindingStatus::Fresh {
            BindingStatus::Fresh
        } else {
            BindingStatus::Deactivated
        };
        let mut updated = BindingRecord::fresh(next_key, generation);
        updated.status = next_status;
        updated.applied_seq_floor = entry.applied_seq_floor;
        *entry = updated;
    }
}
