//! Thin scripted `StateStorePort` unit double (keyed/queued responses + captured calls, zero policy copies).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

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
use skill_issue_domain::breaker::BreakerState;
use skill_issue_domain::governor::{CommittedPermit, TouchSet};
use skill_issue_domain::session::{
    ActiveCatalog, CommittedTurnDecision, NativeReadReport, SessionKey, SessionRef,
    SessionRegistry, TerminalReport, TransitionOutcome,
};

#[derive(Default)]
pub struct MemoryStore {
    pub registry: RefCell<SessionRegistry>,
    pub next_permit_id: Cell<u64>,
    pub admit_queue: RefCell<VecDeque<Result<PermitAdmission, ApplicationError>>>,
    pub admit_calls: RefCell<Vec<PostDebitRequest>>,
    pub claim_probe_queue: RefCell<VecDeque<Option<ClaimedProbe>>>,
    pub claim_probe_calls: RefCell<Vec<ClaimProbeRequest>>,
    pub finalize_queue: RefCell<VecDeque<Result<FenceResult<BreakerState>, ApplicationError>>>,
    pub claim_owner_queue: RefCell<VecDeque<PromptOwnerOutcome>>,
    pub claim_owner_calls: RefCell<Vec<ClaimPromptOwnerRequest>>,
    pub stage_queue: RefCell<VecDeque<LoadStageOutcome>>,
    pub stage_calls: RefCell<Vec<LoadStageCommit>>,
    pub breakers: RefCell<BTreeMap<String, BreakerState>>,
    pub skills: RefCell<Vec<IndexedSkillRecord>>,
    pub roots: RefCell<Vec<ScopedSkillRoot>>,
    pub lexical_hits: RefCell<Vec<LexicalCandidateHit>>,
    pub debounce: RefCell<BTreeMap<SessionKey, DebounceMark>>,
    pub anchors: RefCell<BTreeMap<SessionKey, SemanticAnchor>>,
    pub reset_pending: RefCell<BTreeSet<(SessionKey, u64)>>,
    pub seen_touches: RefCell<BTreeSet<(SessionKey, u64, String)>>,
    pub issues: RefCell<BTreeMap<String, Vec<SkillIssueRecord>>>,
    pub wal_and_fts_ok: RefCell<bool>,
    pub committed_lifecycle: RefCell<Vec<LifecycleTransition>>,
    pub fail_lifecycle: RefCell<Option<ApplicationError>>,
    pub fail_debounce: RefCell<Option<ApplicationError>>,
    pub fail_list_skills: RefCell<Option<ApplicationError>>,
    pub finalized: RefCell<Vec<BreakerFinalizeRequest>>,
    pub scored_commits: RefCell<Vec<ScoredTurnCommit>>,
    pub skipped_commits: RefCell<Vec<SkippedTurnCommit>>,
    pub lexical_queries: RefCell<Vec<String>>,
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
        self.admit_calls
            .borrow()
            .iter()
            .filter(|req| req.endpoint_key == endpoint_key)
            .count()
    }
}

impl StateStorePort for MemoryStore {
    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError> {
        self.admit_calls.borrow_mut().push(req.clone());
        if let Some(scripted) = self.admit_queue.borrow_mut().pop_front() {
            return scripted;
        }
        let id = self.next_permit_id.get() + 1;
        self.next_permit_id.set(id);
        if let Some((session, mark)) = &req.debounce {
            self.debounce
                .borrow_mut()
                .insert(session.key.clone(), mark.clone());
        }
        Ok(PermitAdmission::Admitted(CommittedPermit {
            id,
            scope: req.grant.scope.clone(),
            charged_ms: req.grant.now_ms,
            consumed: true,
        }))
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
        self.claim_probe_calls.borrow_mut().push(req.clone());
        Ok(self.claim_probe_queue.borrow_mut().pop_front().flatten())
    }

    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> Result<FenceResult<BreakerState>, ApplicationError> {
        self.finalized.borrow_mut().push(req.clone());
        self.finalize_queue
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| Ok(FenceResult::Accepted(BreakerState::closed())))
    }

    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError> {
        Ok(self.registry.borrow().clone())
    }

    fn load_session_snapshot(
        &self,
        session: &SessionRef,
        now_ms: u64,
    ) -> Result<Option<SessionSnapshot>, ApplicationError> {
        Ok(self.snapshot_for(session, now_ms))
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        Ok(self.reserve_prompt(req))
    }

    fn claim_prompt_owner(
        &self,
        req: &ClaimPromptOwnerRequest,
    ) -> Result<PromptOwnerOutcome, ApplicationError> {
        self.claim_owner_calls.borrow_mut().push(req.clone());
        Ok(self
            .claim_owner_queue
            .borrow_mut()
            .pop_front()
            .unwrap_or(PromptOwnerOutcome::Claimed))
    }

    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> Result<(), ApplicationError> {
        self.skipped_commits.borrow_mut().push(commit.clone());
        Ok(())
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> Result<FenceResult<CommittedTurnDecision>, ApplicationError> {
        self.scored_commits.borrow_mut().push(commit.clone());
        Ok(self.apply_score(commit))
    }

    fn commit_skipped_turn(
        &self,
        commit: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        self.skipped_commits.borrow_mut().push(commit.clone());
        Ok(self.apply_skip(commit))
    }

    fn record_workspace_touch(
        &self,
        session: &SessionRef,
        tool_id: &str,
        touch: TouchSet,
        event_ms: u64,
    ) -> Result<bool, ApplicationError> {
        let mut reg = self.registry.borrow_mut();
        let key = (session.key.clone(), session.generation, tool_id.to_string());
        let inserted = self.seen_touches.borrow_mut().insert(key);
        if inserted {
            let event_i64 = i64::try_from(event_ms).unwrap_or(i64::MAX);
            reg.record_touch(session, touch, event_ms, event_i64);
        }
        Ok(inserted)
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
        self.stage_calls.borrow_mut().push(commit.clone());
        if let Some(scripted) = self.stage_queue.borrow_mut().pop_front() {
            return Ok(scripted);
        }
        let applied = self.registry.borrow_mut().request_load(
            &commit.session,
            &commit.key,
            commit.slot.clone(),
            commit.event_ts_ms,
            commit.event_ts_ms,
        );
        Ok(if applied == TransitionOutcome::Applied {
            LoadStageOutcome::Staged
        } else {
            LoadStageOutcome::CatalogMismatch
        })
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
        _project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        if let Some(err) = self.fail_list_skills.borrow().clone() {
            return Err(err);
        }
        Ok(self.skills.borrow().clone())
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
        _project_root: &str,
        skill_id: &str,
    ) -> Result<Option<IndexedSkillRecord>, ApplicationError> {
        Ok(self
            .skills
            .borrow()
            .iter()
            .find(|row| row.key.skill_id == skill_id)
            .cloned())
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
