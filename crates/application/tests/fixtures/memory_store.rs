//! Deterministic conditional in-memory `StateStorePort` and `ScorerCachePort` fakes.

use std::cell::RefCell;
use std::collections::BTreeMap;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    BreakerFinalizeRequest, CatalogPublishOutcome, CatalogPublishRequest, ClaimProbeRequest,
    ClaimedProbe, DebounceMark, FenceResult, IndexedSkillRecord, LexicalCandidateHit,
    LifecycleTransition, LoadTerminalCommit, NativeReadCommit, PermitAdmission, PostDebitRequest,
    PromptReservationOutcome, ReservePromptRequest, ScoredTurnCommit, SemanticAnchor,
    SessionSnapshot, SkillIssueRecord, SkippedTurnCommit, StateStorePort, StoreHealth,
};
use skill_issue_domain::breaker::{BreakerState, claim_probe, complete_fenced};
use skill_issue_domain::governor::{DebitLedger, SkipReason, TouchSet};
use skill_issue_domain::session::{
    ActiveCatalog, PendingSlot, SessionKey, SessionRef, SessionRegistry, SkillKey, TerminalReport,
    TransitionOutcome,
};

#[derive(Default)]
pub struct MemoryStore {
    pub registry: RefCell<SessionRegistry>,
    pub ledgers_by_endpoint: RefCell<BTreeMap<String, DebitLedger>>,
    pub breakers: RefCell<BTreeMap<String, BreakerState>>,
    pub skills: RefCell<Vec<IndexedSkillRecord>>,
    pub lexical_hits: RefCell<Vec<LexicalCandidateHit>>,
    pub debounce: RefCell<BTreeMap<SessionKey, DebounceMark>>,
    pub anchors: RefCell<BTreeMap<SessionKey, SemanticAnchor>>,
    pub inflight_owners: RefCell<BTreeMap<(SessionKey, u64, String), String>>,
    pub covered_bits: RefCell<BTreeMap<SessionKey, u64>>,
    pub issues: RefCell<BTreeMap<String, Vec<SkillIssueRecord>>>,
    pub wal_and_fts_ok: RefCell<bool>,
    pub fail_lifecycle: RefCell<Option<ApplicationError>>,
    pub fail_finalize_breaker: RefCell<Option<ApplicationError>>,
    pub force_stale_commit: RefCell<bool>,
    pub on_reserve_hook: RefCell<Option<TouchSet>>,
}

impl MemoryStore {
    pub fn with_catalog(skills: Vec<IndexedSkillRecord>, catalog: ActiveCatalog) -> Self {
        Self {
            registry: RefCell::new(SessionRegistry::new(catalog)),
            skills: RefCell::new(skills),
            wal_and_fts_ok: RefCell::new(true),
            ..Self::default()
        }
    }

    pub fn healthy_empty() -> Self {
        Self {
            wal_and_fts_ok: RefCell::new(true),
            ..Self::default()
        }
    }

    pub fn permit_count_for(&self, endpoint_key: &str) -> usize {
        self.ledgers_by_endpoint
            .borrow()
            .get(endpoint_key)
            .map_or(0, |l| l.permits.len())
    }
}

impl StateStorePort for MemoryStore {
    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError> {
        if !super::system_fakes::breaker_allows_debit(&self.breakers.borrow(), req) {
            return Ok(PermitAdmission::Denied(SkipReason::BreakerDenied));
        }
        let mut ledgers = self.ledgers_by_endpoint.borrow_mut();
        let ledger = ledgers.entry(req.endpoint_key.clone()).or_default();
        let (granted, permit) = match ledger.grant_permit(&req.grant) {
            Ok(pair) => pair,
            Err(reason) => return Ok(PermitAdmission::Denied(reason)),
        };
        let Some((consumed, spent)) = granted.consume_permit(permit.id) else {
            return Ok(PermitAdmission::Denied(SkipReason::Budget));
        };
        *ledger = consumed;
        Ok(PermitAdmission::Admitted(spent))
    }

    fn load_breaker(&self, endpoint_key: &str) -> Result<BreakerState, ApplicationError> {
        Ok(self
            .breakers
            .borrow()
            .get(endpoint_key)
            .cloned()
            .unwrap_or_else(BreakerState::closed))
    }

    fn claim_breaker_probe(
        &self,
        req: &ClaimProbeRequest,
    ) -> Result<Option<ClaimedProbe>, ApplicationError> {
        let mut breakers = self.breakers.borrow_mut();
        let cur = breakers
            .get(&req.endpoint_key)
            .cloned()
            .unwrap_or_else(BreakerState::closed);
        let Some(next) = claim_probe(&cur, req.params, &req.owner, req.now_ms) else {
            return Ok(None);
        };
        let epoch = next.epoch;
        breakers.insert(req.endpoint_key.clone(), next.clone());
        Ok(Some(ClaimedProbe {
            breaker: next,
            owner: req.owner.clone(),
            epoch,
        }))
    }

    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> Result<FenceResult<BreakerState>, ApplicationError> {
        if let Some(err) = self.fail_finalize_breaker.borrow().clone() {
            return Err(err);
        }
        let mut breakers = self.breakers.borrow_mut();
        let cur = breakers
            .get(&req.endpoint_key)
            .cloned()
            .unwrap_or_else(BreakerState::closed);
        let Some(next) = complete_fenced(
            &cur,
            req.params,
            req.fence.owner.as_deref(),
            req.fence.epoch,
            req.outcome,
            req.now_ms,
        ) else {
            return Ok(FenceResult::StaleFence);
        };
        breakers.insert(req.endpoint_key.clone(), next.clone());
        Ok(FenceResult::Accepted(next))
    }

    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError> {
        Ok(self.registry.borrow().clone())
    }

    fn load_session_snapshot(
        &self,
        session: &SessionRef,
        now_ms: u64,
    ) -> Result<Option<SessionSnapshot>, ApplicationError> {
        let reg = self.registry.borrow();
        let anchor = self.anchors.borrow().get(&session.key).cloned();
        let covered = self
            .covered_bits
            .borrow()
            .get(&session.key)
            .copied()
            .unwrap_or(0);
        Ok(super::system_fakes::build_snapshot(
            &reg, session, now_ms, anchor, covered,
        ))
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        let key = (
            req.session.key.clone(),
            req.session.generation,
            req.prompt_id.clone(),
        );
        if self.inflight_owners.borrow().contains_key(&key) {
            return Ok(PromptReservationOutcome::InFlight);
        }
        let mut reg = self.registry.borrow_mut();
        let Some(turn_seq) = reg.reserve_turn(
            &req.session,
            &req.prompt_id,
            &req.request_digest,
            req.event_ts_ms,
        ) else {
            return Ok(PromptReservationOutcome::Duplicate);
        };
        let rev = reg.catalog.revision;
        if let Some(touch) = self.on_reserve_hook.borrow_mut().take() {
            let ms = u64::try_from(req.event_ts_ms.max(0)).unwrap_or(0);
            reg.record_touch(&req.session, touch, ms);
        }
        self.inflight_owners
            .borrow_mut()
            .insert(key, req.owner_token.clone());
        Ok(PromptReservationOutcome::Reserved {
            turn_seq,
            owner_token: req.owner_token.clone(),
            catalog_revision: rev,
        })
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        let key = (
            commit.session.key.clone(),
            commit.session.generation,
            commit.prompt_id.clone(),
        );
        let owner_ok = self
            .inflight_owners
            .borrow()
            .get(&key)
            .is_some_and(|o| o == &commit.owner_token);
        if !owner_ok || *self.force_stale_commit.borrow() {
            return Ok(FenceResult::StaleFence);
        }
        let applied =
            super::system_fakes::apply_scored_in_reg(&mut self.registry.borrow_mut(), commit);
        self.inflight_owners.borrow_mut().remove(&key);
        if applied != TransitionOutcome::Applied {
            return Ok(FenceResult::StaleFence);
        }
        super::system_fakes::record_commit_effects(
            commit,
            &self.anchors,
            &self.covered_bits,
            &self.debounce,
        );
        Ok(FenceResult::Accepted(()))
    }

    fn commit_skipped_turn(
        &self,
        commit: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        let key = (
            commit.session.key.clone(),
            commit.session.generation,
            commit.prompt_id.clone(),
        );
        let owner_ok = self
            .inflight_owners
            .borrow()
            .get(&key)
            .is_some_and(|o| o == &commit.owner_token);
        if !owner_ok {
            return Ok(FenceResult::StaleFence);
        }
        let mut reg = self.registry.borrow_mut();
        let applied = reg.apply_turn_skipped(
            &commit.session,
            &commit.prompt_id,
            commit.turn_seq,
            commit.event_ts_ms,
        );
        self.inflight_owners.borrow_mut().remove(&key);
        if applied != TransitionOutcome::Applied {
            return Ok(FenceResult::StaleFence);
        }
        if commit.invalidate_anchor {
            self.anchors.borrow_mut().remove(&commit.session.key);
        }
        Ok(FenceResult::Accepted(()))
    }

    fn record_workspace_touch(
        &self,
        session: &SessionRef,
        touch: TouchSet,
        event_ms: u64,
    ) -> Result<bool, ApplicationError> {
        let mut reg = self.registry.borrow_mut();
        let exists = reg
            .sessions
            .get(&session.key)
            .is_some_and(|s| s.session_ref() == session);
        if !exists {
            return Ok(false);
        }
        reg.record_touch(session, touch, event_ms);
        Ok(true)
    }

    fn load_debounce_mark(
        &self,
        session: &SessionRef,
    ) -> Result<Option<DebounceMark>, ApplicationError> {
        Ok(self
            .debounce
            .borrow()
            .get(&session.key)
            .filter(|m| m.generation == session.generation)
            .cloned())
    }

    fn record_debounce_mark(
        &self,
        session: &SessionRef,
        mark: &DebounceMark,
    ) -> Result<(), ApplicationError> {
        self.debounce
            .borrow_mut()
            .insert(session.key.clone(), mark.clone());
        Ok(())
    }

    fn stage_load_request(
        &self,
        session: &SessionRef,
        key: &SkillKey,
        slot: PendingSlot,
        event_ts_ms: i64,
    ) -> Result<TransitionOutcome, ApplicationError> {
        Ok(self
            .registry
            .borrow_mut()
            .request_load(session, key, slot, event_ts_ms))
    }

    fn apply_load_terminal_report(
        &self,
        commit: &LoadTerminalCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        Ok(self.registry.borrow_mut().apply_load_terminal(
            TerminalReport {
                target: &commit.session,
                key: &commit.key,
                invocation_id: commit.invocation_id,
                channel: commit.channel,
                payload: commit.payload.clone(),
                native_witness: commit.native_witness.as_ref(),
            },
            commit.event_ts_ms,
        ))
    }

    fn apply_native_read_event(
        &self,
        commit: &NativeReadCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        Ok(self.registry.borrow_mut().apply_native_read(
            &commit.session,
            &commit.key,
            &commit.witness,
            commit.receipt_ts_ms,
            commit.event_ts_ms,
        ))
    }

    fn apply_lifecycle(
        &self,
        event: &LifecycleTransition,
    ) -> Result<TransitionOutcome, ApplicationError> {
        if let Some(err) = self.fail_lifecycle.borrow().clone() {
            return Err(err);
        }
        super::apply_lifecycle_to_reg(&mut self.registry.borrow_mut(), event)
    }

    fn list_eligible_skills(
        &self,
        _project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        Ok(self.skills.borrow().clone())
    }

    fn query_lexical_candidates(
        &self,
        _p: &str,
        _q: &str,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        Ok(self.lexical_hits.borrow().clone())
    }

    fn load_skill_record(
        &self,
        _project_root: &str,
        skill_id: &str,
    ) -> Result<Option<IndexedSkillRecord>, ApplicationError> {
        Ok(self
            .skills
            .borrow()
            .iter()
            .find(|r| r.key.skill_id == skill_id)
            .cloned())
    }

    fn publish_catalog_atomic(
        &self,
        req: &CatalogPublishRequest,
    ) -> Result<CatalogPublishOutcome, ApplicationError> {
        let published = super::apply_catalog_publish(
            &mut self.registry.borrow_mut(),
            req,
            &self.skills,
            &self.issues,
        );
        Ok(published)
    }

    fn health_check(&self) -> Result<StoreHealth, ApplicationError> {
        let issues: usize = self.issues.borrow().values().map(Vec::len).sum();
        Ok(StoreHealth {
            wal_and_fts_ok: *self.wal_and_fts_ok.borrow(),
            catalog_revision: self.registry.borrow().catalog.revision,
            indexed_skills: self.skills.borrow().len(),
            issue_count: issues,
        })
    }
}
