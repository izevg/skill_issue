//! Thin scripted `StateStorePort` unit double (keyed responses + captured calls, zero policy copies).

use std::cell::RefCell;

pub mod prompt;
pub mod routes;
use routes::{Admission, DebitKey, EvidenceTable, RetrievalMode, Routes};

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    BreakerFinalizeRequest, CatalogPublishOutcome, CatalogPublishRequest, ClaimProbeRequest,
    ClaimPromptOwnerRequest, ClaimedProbe, DebounceMark, FenceResult, GovernanceAuditSnapshot,
    IndexedSkillRecord, LexicalCandidateHit, LifecycleCommitOutcome, LifecycleTransition,
    LoadStageCommit, LoadStageOutcome, LoadTerminalCommit, NativeReadCommit, PermitAdmission,
    PostDebitRequest, PromptOwnerOutcome, PromptReservationOutcome, ReservePromptRequest,
    RetrievalSkill, ScopedSkillRoot, ScoredTurnCommit, SessionSnapshot, SkillIssueRecord,
    SkippedTurnCommit, StateStorePort, StoreHealth,
};
use skill_issue_domain::breaker::BreakerState;
use skill_issue_domain::governor::TouchSet;
use skill_issue_domain::session::{
    CommittedTurnDecision, SessionRef, SessionRegistry, SkillKey, TransitionOutcome,
};

#[derive(Default)]
pub struct MemoryStore {
    pub registry: RefCell<SessionRegistry>,
    pub admissions: Routes<DebitKey, Admission>,
    pub admit_calls: RefCell<Vec<PostDebitRequest>>,
    pub probe_replies: Routes<(String, i64), Option<ClaimedProbe>>,
    pub claim_probe_calls: RefCell<Vec<ClaimProbeRequest>>,
    pub completions: Routes<(String, u64), FenceResult<BreakerState>>,
    pub owners: Routes<(SessionRef, String), PromptOwnerOutcome>,
    pub claim_owner_calls: RefCell<Vec<ClaimPromptOwnerRequest>>,
    pub stages: Routes<(SessionRef, SkillKey, u64), LoadStageOutcome>,
    pub stage_calls: RefCell<Vec<LoadStageCommit>>,
    pub breakers: Routes<String, BreakerState>,
    pub breaker_calls: RefCell<Vec<String>>,
    pub revisions: Routes<(String, u64, RetrievalMode), Vec<RetrievalSkill>>,
    pub session_revisions: Routes<(SessionRef, u64), Vec<RetrievalSkill>>,
    pub payloads: Routes<(String, u64, SkillKey), IndexedSkillRecord>,
    pub publications: Routes<(u64, u64), CatalogPublishOutcome>,
    pub publish_calls: RefCell<Vec<CatalogPublishRequest>>,
    pub skills: RefCell<Vec<IndexedSkillRecord>>,
    pub list_eligible_calls: RefCell<usize>,
    pub roots: RefCell<Vec<ScopedSkillRoot>>,
    pub issues: RefCell<Vec<SkillIssueRecord>>,
    pub evidence: EvidenceTable,
    pub debounce: Routes<SessionRef, Result<Option<DebounceMark>, ApplicationError>>,
    pub debounce_calls: RefCell<Vec<SessionRef>>,
    pub snapshots: Routes<SessionRef, Option<SessionSnapshot>>,
    pub reservations: Routes<(SessionRef, String), PromptReservationOutcome>,
    pub reserve_calls: RefCell<Vec<ReservePromptRequest>>,
    pub scores: Routes<(SessionRef, String, u64), FenceResult<CommittedTurnDecision>>,
    pub skips: Routes<(SessionRef, String, u64), FenceResult<()>>,
    pub terminals: Routes<(SessionRef, SkillKey, u64), TransitionOutcome>,
    pub terminal_calls: RefCell<Vec<LoadTerminalCommit>>,
    pub native_reads: Routes<(SessionRef, SkillKey, i64), TransitionOutcome>,
    pub native_calls: RefCell<Vec<NativeReadCommit>>,
    pub touches: Routes<(SessionRef, String), bool>,
    pub touch_calls: RefCell<Vec<(SessionRef, String, TouchSet, u64)>>,
    pub wal_and_fts_ok: RefCell<bool>,
    pub lifecycle: Routes<LifecycleTransition, Result<LifecycleCommitOutcome, ApplicationError>>,
    pub lifecycle_calls: RefCell<Vec<LifecycleTransition>>,
    pub finalized: RefCell<Vec<BreakerFinalizeRequest>>,
    pub telemetry: RefCell<
        Vec<(
            Option<SessionRef>,
            skill_issue_application::ports::RuntimeTelemetry,
        )>,
    >,
    pub governance_audits: Routes<String, GovernanceAuditSnapshot>,
    pub scored_commits: RefCell<Vec<ScoredTurnCommit>>,
    pub finished: RefCell<Vec<SkippedTurnCommit>>,
    pub skipped_commits: RefCell<Vec<SkippedTurnCommit>>,
    pub lexical_queries: RefCell<Vec<String>>,
}

impl StateStorePort for MemoryStore {
    fn load_governance_audit_snapshot(
        &self,
        project: &str,
    ) -> Result<GovernanceAuditSnapshot, ApplicationError> {
        Ok(self.governance_audits.answer(project.into()))
    }

    fn record_runtime_telemetry(
        &self,
        session: Option<&SessionRef>,
        observation: skill_issue_application::ports::RuntimeTelemetry,
    ) -> Result<(), ApplicationError> {
        self.telemetry
            .borrow_mut()
            .push((session.cloned(), observation));
        Ok(())
    }

    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError> {
        self.admit_calls.borrow_mut().push(req.clone());
        self.admissions.answer((
            req.endpoint_key.clone(),
            req.grant.scope.clone(),
            req.required_posts,
        ))
    }

    fn load_breaker(&self, endpoint_key: &str) -> Result<BreakerState, ApplicationError> {
        self.breaker_calls.borrow_mut().push(endpoint_key.into());
        Ok(self.breakers.answer(endpoint_key.into()))
    }

    fn claim_breaker_probe(
        &self,
        req: &ClaimProbeRequest,
    ) -> Result<Option<ClaimedProbe>, ApplicationError> {
        self.claim_probe_calls.borrow_mut().push(req.clone());
        Ok(self
            .probe_replies
            .answer((req.endpoint_key.clone(), req.now_ms)))
    }

    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> Result<FenceResult<BreakerState>, ApplicationError> {
        self.finalized.borrow_mut().push(req.clone());
        Ok(self
            .completions
            .answer((req.endpoint_key.clone(), req.fence.epoch)))
    }

    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError> {
        Ok(self.registry.borrow().clone())
    }

    fn load_session_snapshot(
        &self,
        session: &SessionRef,
        _now_ms: u64,
    ) -> Result<Option<SessionSnapshot>, ApplicationError> {
        Ok(self.snapshots.answer(session.clone()))
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        self.reserve_calls.borrow_mut().push(req.clone());
        Ok(self
            .reservations
            .answer((req.session.clone(), req.prompt_id.clone())))
    }

    fn claim_prompt_owner(
        &self,
        req: &ClaimPromptOwnerRequest,
    ) -> Result<PromptOwnerOutcome, ApplicationError> {
        self.claim_owner_calls.borrow_mut().push(req.clone());
        Ok(self
            .owners
            .answer((req.session.clone(), req.prompt_id.clone())))
    }

    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> Result<(), ApplicationError> {
        self.finished.borrow_mut().push(commit.clone());
        Ok(())
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> Result<FenceResult<CommittedTurnDecision>, ApplicationError> {
        self.scored_commits.borrow_mut().push(commit.clone());
        Ok(self.scores.answer((
            commit.session.clone(),
            commit.prompt_id.clone(),
            commit.turn_seq,
        )))
    }

    fn commit_skipped_turn(
        &self,
        commit: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        self.skipped_commits.borrow_mut().push(commit.clone());
        Ok(self.skips.answer((
            commit.session.clone(),
            commit.prompt_id.clone(),
            commit.turn_seq,
        )))
    }

    fn record_workspace_touch(
        &self,
        session: &SessionRef,
        tool_id: &str,
        touch: TouchSet,
        event_ms: u64,
    ) -> Result<bool, ApplicationError> {
        self.touch_calls
            .borrow_mut()
            .push((session.clone(), tool_id.into(), touch, event_ms));
        Ok(self.touches.answer((session.clone(), tool_id.into())))
    }

    fn load_debounce_mark(
        &self,
        session: &SessionRef,
    ) -> Result<Option<DebounceMark>, ApplicationError> {
        self.debounce_calls.borrow_mut().push(session.clone());
        self.debounce.answer(session.clone())
    }

    fn stage_load_request(
        &self,
        commit: &LoadStageCommit,
    ) -> Result<LoadStageOutcome, ApplicationError> {
        self.stage_calls.borrow_mut().push(commit.clone());
        Ok(self.stages.answer((
            commit.session.clone(),
            commit.key.clone(),
            commit.slot.invocation_id,
        )))
    }

    fn apply_load_terminal_report(
        &self,
        commit: &LoadTerminalCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        self.terminal_calls.borrow_mut().push(commit.clone());
        Ok(self.terminals.answer((
            commit.session.clone(),
            commit.key.clone(),
            commit.invocation_id,
        )))
    }

    fn apply_native_read_event(
        &self,
        commit: &NativeReadCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        self.native_calls.borrow_mut().push(commit.clone());
        Ok(self.native_reads.answer((
            commit.session.clone(),
            commit.key.clone(),
            commit.receipt_ts_ms,
        )))
    }

    fn apply_lifecycle(
        &self,
        event: &LifecycleTransition,
    ) -> Result<LifecycleCommitOutcome, ApplicationError> {
        self.lifecycle_calls.borrow_mut().push(event.clone());
        self.lifecycle.answer(event.clone())
    }

    fn list_eligible_skills(
        &self,
        _project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        *self.list_eligible_calls.borrow_mut() += 1;
        Ok(self.skills.borrow().clone())
    }

    fn list_eligible_skills_with_revision(
        &self,
        project_root: &str,
    ) -> Result<(u64, Vec<RetrievalSkill>), ApplicationError> {
        let rev = self.registry.borrow().catalog.revision;
        Ok((
            rev,
            self.list_eligible_skills_at_revision(project_root, rev)?,
        ))
    }

    fn list_pull_skills_with_revision(
        &self,
        project: &str,
    ) -> Result<(u64, Vec<RetrievalSkill>), ApplicationError> {
        let rev = self.registry.borrow().catalog.revision;
        Ok((rev, self.list_pull_skills_at_revision(project, rev)?))
    }

    fn list_skill_roots(&self) -> Result<Vec<ScopedSkillRoot>, ApplicationError> {
        Ok(self.roots.borrow().clone())
    }

    fn query_lexical_candidates(
        &self,
        project: &str,
        query: &str,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        let revision = self.registry.borrow().catalog.revision;
        self.query_lexical_candidates_at_revision(project, query, revision)
    }

    fn query_lexical_candidates_at_revision(
        &self,
        project_root: &str,
        query: &str,
        expected_revision: u64,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        self.lexical_reply(
            project_root,
            query,
            expected_revision,
            RetrievalMode::Semantic,
        )
    }

    fn list_pull_skills_at_revision(
        &self,
        project: &str,
        revision: u64,
    ) -> Result<Vec<RetrievalSkill>, ApplicationError> {
        self.revisions
            .try_answer(&(project.into(), revision, RetrievalMode::Pull))
            .ok_or_else(routes::stale)
    }

    fn query_pull_lexical_candidates_at_revision(
        &self,
        project_root: &str,
        query: &str,
        expected_revision: u64,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        self.lexical_reply(project_root, query, expected_revision, RetrievalMode::Pull)
    }

    fn list_skill_issues(
        &self,
        scope_root_id: Option<&str>,
    ) -> Result<Vec<SkillIssueRecord>, ApplicationError> {
        Ok(self
            .issues
            .borrow()
            .iter()
            .filter(|row| scope_root_id.is_none_or(|scope| row.scope_root_id == scope))
            .cloned()
            .collect())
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
    ) -> Result<Vec<RetrievalSkill>, ApplicationError> {
        *self.list_eligible_calls.borrow_mut() += 1;
        self.revisions
            .try_answer(&(project.into(), revision, RetrievalMode::Semantic))
            .ok_or_else(routes::stale)
    }

    fn list_session_skills_at_revision(
        &self,
        session: &SessionRef,
        revision: u64,
    ) -> Result<Vec<RetrievalSkill>, ApplicationError> {
        self.session_revisions
            .try_answer(&(session.clone(), revision))
            .ok_or_else(routes::stale)
    }

    fn hydrate_winners_at_revision(
        &self,
        project: &str,
        revision: u64,
        keys: &[SkillKey],
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        keys.iter()
            .map(|key| {
                self.payloads
                    .try_answer(&(project.into(), revision, key.clone()))
                    .ok_or_else(routes::stale)
            })
            .collect()
    }

    fn publish_catalog_atomic(
        &self,
        req: &CatalogPublishRequest,
    ) -> Result<CatalogPublishOutcome, ApplicationError> {
        self.publish_calls.borrow_mut().push(req.clone());
        Ok(self
            .publications
            .answer((req.expected_revision, req.catalog.revision)))
    }

    fn health_check(&self) -> Result<StoreHealth, ApplicationError> {
        Ok(StoreHealth {
            wal_and_fts_ok: *self.wal_and_fts_ok.borrow(),
            catalog_revision: self.registry.borrow().catalog.revision,
            indexed_skills: self.skills.borrow().len(),
            issue_count: 0,
            alias_set_digest: String::new(),
        })
    }
}
