//! Thin in-memory `StateStorePort` fixture delegating directly to domain types.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

mod admission;
mod prompt;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    BreakerFinalizeRequest, CatalogPublishOutcome, CatalogPublishRequest, ClaimProbeRequest,
    ClaimPromptOwnerRequest, ClaimedProbe, DebounceMark, FenceResult, IndexedSkillRecord,
    LexicalCandidateHit, LifecycleCommitOutcome, LifecycleTransition, LoadStageCommit,
    LoadStageOutcome, LoadTerminalCommit, NativeReadCommit, PermitAdmission, PostDebitRequest,
    PromptOwnerOutcome, PromptReservationOutcome, ReservePromptRequest, ScopedSkillRoot,
    ScoredTurnCommit, SemanticAnchor, SessionSnapshot, SkillIssueRecord, SkippedTurnCommit,
    StateStorePort, StoreHealth,
};
use skill_issue_domain::breaker::{BreakerState, CompletionOutcome, claim_probe};
use skill_issue_domain::governor::{CommittedPermit, DebitLedger, TouchSet};
use skill_issue_domain::session::{
    ActiveCatalog, CommittedTurnDecision, NativeReadReport, SessionKey, SessionRef,
    SessionRegistry, TerminalReport, TransitionOutcome,
};

#[derive(Default)]
pub struct MemoryStore {
    pub registry: RefCell<SessionRegistry>,
    pub permit_ledger: RefCell<DebitLedger>,
    pub permit_endpoints: RefCell<BTreeMap<u64, String>>,
    pub permit_fences: RefCell<BTreeMap<u64, skill_issue_application::ports::BreakerFence>>,
    pub breakers: RefCell<BTreeMap<String, BreakerState>>,
    pub embargo_receipts: RefCell<BTreeMap<u64, BreakerState>>,
    pub skills: RefCell<Vec<IndexedSkillRecord>>,
    pub roots: RefCell<Vec<ScopedSkillRoot>>,
    pub lexical_hits: RefCell<Vec<LexicalCandidateHit>>,
    pub debounce: RefCell<BTreeMap<SessionKey, DebounceMark>>,
    pub anchors: RefCell<BTreeMap<SessionKey, SemanticAnchor>>,
    pub inflight_owners: RefCell<BTreeMap<(SessionKey, u64), String>>,
    pub reset_pending: RefCell<BTreeSet<(SessionKey, u64)>>,
    pub seen_touches: RefCell<BTreeSet<(SessionKey, u64, String)>>,
    pub issues: RefCell<BTreeMap<String, Vec<SkillIssueRecord>>>,
    pub wal_and_fts_ok: RefCell<bool>,
    pub committed_lifecycle: RefCell<Vec<LifecycleTransition>>,
    pub fail_lifecycle: RefCell<Option<ApplicationError>>,
    pub fail_admit: RefCell<Option<ApplicationError>>,
    pub deny_admit: RefCell<Option<PermitAdmission>>,
    pub fail_debounce: RefCell<Option<ApplicationError>>,
    pub fail_list_skills: RefCell<Option<ApplicationError>>,
    pub admission_breaker_override: RefCell<BTreeMap<String, BreakerState>>,
    pub finalized: RefCell<Vec<BreakerFinalizeRequest>>,
    pub scored_commits: RefCell<Vec<ScoredTurnCommit>>,
    pub lexical_queries: RefCell<Vec<String>>,
    pub fail_finalize_breaker: RefCell<Option<ApplicationError>>,
    pub force_stale_commit: RefCell<bool>,
    pub on_reserve_hook: RefCell<Option<TouchSet>>,
}

impl MemoryStore {
    pub fn with_catalog(skills: Vec<IndexedSkillRecord>, catalog: ActiveCatalog) -> Self {
        Self {
            registry: RefCell::new(SessionRegistry::new(catalog)),
            skills: RefCell::new(skills),
            roots: RefCell::new(vec![super::global_root()]),
            wal_and_fts_ok: RefCell::new(true),
            ..Self::default()
        }
    }

    pub fn healthy_empty() -> Self {
        Self {
            wal_and_fts_ok: RefCell::new(true),
            roots: RefCell::new(vec![super::global_root()]),
            ..Self::default()
        }
    }

    pub fn permit_count_for(&self, endpoint_key: &str) -> usize {
        self.permit_endpoints
            .borrow()
            .values()
            .filter(|key| *key == endpoint_key)
            .count()
    }
}

impl StateStorePort for MemoryStore {
    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError> {
        if let Some(err) = self.fail_admit.borrow_mut().take() {
            return Err(err);
        }
        if let Some(breaker) = self
            .admission_breaker_override
            .borrow_mut()
            .remove(&req.endpoint_key)
        {
            self.breakers
                .borrow_mut()
                .insert(req.endpoint_key.clone(), breaker);
        }
        if let Some(denial) = self.deny_admit.borrow_mut().take() {
            return Ok(denial);
        }
        Ok(self
            .admit(req)
            .map_or_else(|denial| denial, PermitAdmission::Admitted))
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
        Ok(
            claim_probe(&cur, req.params, &req.owner, req.now_ms).map(|next| {
                breakers.insert(req.endpoint_key.clone(), next.clone());
                ClaimedProbe {
                    epoch: next.epoch,
                    breaker: next,
                    owner: req.owner.clone(),
                }
            }),
        )
    }

    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> Result<FenceResult<BreakerState>, ApplicationError> {
        self.finalized.borrow_mut().push(req.clone());
        if let Some(err) = self.fail_finalize_breaker.borrow_mut().take() {
            return Err(err);
        }
        let mut breakers = self.breakers.borrow_mut();
        let cur = breakers
            .get(&req.endpoint_key)
            .cloned()
            .unwrap_or_else(BreakerState::closed);
        let Some(next) = self.complete_breaker(req, &cur) else {
            return Ok(FenceResult::StaleFence);
        };
        if let Some(permit) = req
            .permit
            .as_ref()
            .filter(|_| matches!(req.outcome, CompletionOutcome::Http429 { .. }))
        {
            self.embargo_receipts
                .borrow_mut()
                .insert(permit.id, next.clone());
        }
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
        let key = (session.key.clone(), session.generation);
        Ok(
            super::system_fakes::build_snapshot(&reg, session, now_ms, anchor).map(|mut snap| {
                snap.reset_pending = self.reset_pending.borrow().contains(&key);
                snap
            }),
        )
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        Ok(self.reserve(req))
    }

    fn claim_prompt_owner(
        &self,
        req: &ClaimPromptOwnerRequest,
    ) -> Result<PromptOwnerOutcome, ApplicationError> {
        Ok(self.claim_owner(req))
    }

    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> Result<(), ApplicationError> {
        self.commit_skipped_turn(commit)?;
        self.release_owner(commit);
        Ok(())
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> Result<FenceResult<CommittedTurnDecision>, ApplicationError> {
        self.scored_commits.borrow_mut().push(commit.clone());
        Ok(self.apply_owned_score(commit))
    }

    fn commit_skipped_turn(
        &self,
        commit: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        Ok(self.apply_owned_skip(commit))
    }

    fn record_workspace_touch(
        &self,
        session: &SessionRef,
        tool_id: &str,
        touch: TouchSet,
        event_ms: u64,
    ) -> Result<bool, ApplicationError> {
        let mut reg = self.registry.borrow_mut();
        let key = (session.key.clone(), session.generation);
        let event_i64 = i64::try_from(event_ms).unwrap_or(i64::MAX);
        let accepted = reg
            .sessions
            .get(&session.key)
            .filter(|s| s.session_ref() == session && event_i64 > s.watermark_ms)
            .is_some_and(|_| {
                self.seen_touches
                    .borrow_mut()
                    .insert((key.0.clone(), key.1, tool_id.to_string()))
            });
        if accepted {
            reg.record_touch(session, touch, event_ms, event_i64);
        }
        Ok(accepted)
    }

    fn load_debounce_mark(
        &self,
        session: &SessionRef,
    ) -> Result<Option<DebounceMark>, ApplicationError> {
        if let Some(err) = self.fail_debounce.borrow().clone() {
            return Err(err);
        }
        Ok(self
            .debounce
            .borrow()
            .get(&session.key)
            .filter(|m| m.generation == session.generation)
            .cloned())
    }

    fn stage_load_request(
        &self,
        commit: &LoadStageCommit,
    ) -> Result<LoadStageOutcome, ApplicationError> {
        Ok(self.stage(commit))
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
            commit.event_ts_ms,
        ))
    }

    fn apply_native_read_event(
        &self,
        commit: &NativeReadCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        Ok(self
            .registry
            .borrow_mut()
            .apply_native_read(NativeReadReport {
                target: &commit.session,
                key: &commit.key,
                witness: &commit.witness,
                receipt_ts_ms: commit.receipt_ts_ms,
                event_ts_ms: commit.event_ts_ms,
                now_ms: commit.event_ts_ms,
            }))
    }

    fn apply_lifecycle(
        &self,
        event: &LifecycleTransition,
    ) -> Result<LifecycleCommitOutcome, ApplicationError> {
        if let Some(err) = self.fail_lifecycle.borrow().clone() {
            return Err(err);
        }
        let mut committed = self.committed_lifecycle.borrow_mut();
        if committed.contains(event) {
            return Ok(LifecycleCommitOutcome::CommittedReplay);
        }
        let ts = match event {
            LifecycleTransition::Start(m)
            | LifecycleTransition::Compact { meta: m, .. }
            | LifecycleTransition::Retire(m) => m.event_ts_ms,
            LifecycleTransition::Fork { event_ts_ms, .. } => *event_ts_ms,
        };
        let outcome = event.apply_to(&mut self.registry.borrow_mut(), ts)?;
        if outcome == TransitionOutcome::Applied {
            committed.push(event.clone());
            Ok(LifecycleCommitOutcome::Applied)
        } else {
            Ok(LifecycleCommitOutcome::Rejected)
        }
    }

    fn list_eligible_skills(
        &self,
        project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        if let Some(err) = self.fail_list_skills.borrow().clone() {
            return Err(err);
        }
        Ok(self.visible_winners(project_root).into_values().collect())
    }

    fn list_eligible_skills_with_revision(
        &self,
        project_root: &str,
    ) -> Result<(u64, Vec<IndexedSkillRecord>), ApplicationError> {
        let list = self.list_eligible_skills(project_root)?;
        Ok((self.registry.borrow().catalog.revision, list))
    }

    fn list_skill_roots(&self) -> Result<Vec<ScopedSkillRoot>, ApplicationError> {
        Ok(self.roots.borrow().clone())
    }

    fn query_lexical_candidates(
        &self,
        _p: &str,
        query: &str,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        self.lexical_queries.borrow_mut().push(query.to_string());
        Ok(self.lexical_hits.borrow().clone())
    }

    fn load_skill_record(
        &self,
        project_root: &str,
        skill_id: &str,
    ) -> Result<Option<IndexedSkillRecord>, ApplicationError> {
        Ok(self.visible_winners(project_root).remove(skill_id))
    }

    fn load_skill_root(
        &self,
        scope_root_id: &str,
    ) -> Result<Option<ScopedSkillRoot>, ApplicationError> {
        Ok(self
            .roots
            .borrow()
            .iter()
            .find(|root| root.scope_root_id == scope_root_id)
            .cloned())
    }

    fn list_eligible_skills_at_revision(
        &self,
        project: &str,
        revision: u64,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        if self.registry.borrow().catalog.revision != revision {
            return Err(ApplicationError::SessionBindingConflict(
                "bound catalog revision changed".into(),
            ));
        }
        self.list_eligible_skills(project)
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
        if matches!(published, CatalogPublishOutcome::Published { .. }) {
            self.roots.replace(req.roots.clone());
        }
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
