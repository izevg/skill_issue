//! Deterministic conditional in-memory `StateStorePort` and `ScorerCachePort` fakes.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

mod admission;
mod prompt;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    BreakerFinalizeRequest, CatalogPublishOutcome, CatalogPublishRequest, ClaimProbeRequest,
    ClaimedProbe, DebounceMark, FenceResult, IndexedSkillRecord, LexicalCandidateHit,
    LifecycleTransition, LoadStageCommit, LoadStageOutcome, LoadTerminalCommit, NativeReadCommit,
    PermitAdmission, PostDebitRequest, PromptReservationOutcome, ReservePromptRequest,
    ScoredTurnCommit, SemanticAnchor, SessionSnapshot, SkillIssueRecord, SkippedTurnCommit,
    StateStorePort, StoreHealth,
};
use skill_issue_domain::breaker::{BreakerState, CompletionOutcome, claim_probe};
use skill_issue_domain::governor::{CommittedPermit, DebitLedger, TouchSet};
use skill_issue_domain::session::{
    ActiveCatalog, SessionKey, SessionRef, SessionRegistry, TerminalReport, TransitionOutcome,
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
    pub roots: RefCell<Vec<skill_issue_application::ports::ScopedSkillRoot>>,
    pub lexical_hits: RefCell<Vec<LexicalCandidateHit>>,
    pub debounce: RefCell<BTreeMap<SessionKey, DebounceMark>>,
    pub anchors: RefCell<BTreeMap<SessionKey, SemanticAnchor>>,
    pub inflight_owners: RefCell<BTreeMap<(SessionKey, u64), String>>,
    pub reset_pending: RefCell<BTreeSet<(SessionKey, u64)>>,
    pub seen_touches: RefCell<BTreeSet<(SessionKey, u64, String)>>,
    pub weak_focus: RefCell<BTreeMap<(SessionKey, u64), skill_issue_domain::governor::TouchFocus>>,
    pub covered_bits: RefCell<BTreeMap<SessionKey, u64>>,
    pub issues: RefCell<BTreeMap<String, Vec<SkillIssueRecord>>>,
    pub wal_and_fts_ok: RefCell<bool>,
    pub committed_lifecycle: RefCell<Vec<LifecycleTransition>>,
    pub fail_lifecycle: RefCell<Option<ApplicationError>>,
    pub fail_admit: RefCell<Option<ApplicationError>>,
    pub deny_admit: RefCell<Option<PermitAdmission>>,
    pub fail_debounce: RefCell<Option<ApplicationError>>,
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
        self.fail_admit.borrow_mut().take().map_or(Ok(()), Err)?;
        self.admission_breaker_override
            .borrow_mut()
            .remove(&req.endpoint_key)
            .into_iter()
            .for_each(|breaker| {
                self.breakers
                    .borrow_mut()
                    .insert(req.endpoint_key.clone(), breaker);
            });
        Ok(self.deny_admit.borrow_mut().take().unwrap_or_else(|| {
            self.admit(req)
                .map_or_else(|denial| denial, PermitAdmission::Admitted)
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
        self.fail_finalize_breaker
            .borrow_mut()
            .take()
            .map_or(Ok(()), Err)?;
        let mut breakers = self.breakers.borrow_mut();
        let cur = breakers
            .get(&req.endpoint_key)
            .cloned()
            .unwrap_or_else(BreakerState::closed);
        let next = self.complete_breaker(req, &cur);
        Ok(next.map_or(FenceResult::StaleFence, |next| {
            req.permit
                .as_ref()
                .filter(|_| matches!(req.outcome, CompletionOutcome::Http429 { .. }))
                .into_iter()
                .for_each(|permit| {
                    self.embargo_receipts
                        .borrow_mut()
                        .insert(permit.id, next.clone());
                });
            breakers.insert(req.endpoint_key.clone(), next.clone());
            FenceResult::Accepted(next)
        }))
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
        let key = (session.key.clone(), session.generation);
        Ok(
            super::system_fakes::build_snapshot(&reg, session, now_ms, anchor, covered).map(
                |mut snapshot| {
                    snapshot.reset_pending = self.reset_pending.borrow().contains(&key);
                    snapshot.weak_touch_mask = self
                        .weak_focus
                        .borrow()
                        .get(&key)
                        .filter(|focus| !focus.is_expired_at(now_ms))
                        .map_or(0, |focus| focus.pending.weak);
                    snapshot
                },
            ),
        )
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        Ok(self.reserve(req))
    }

    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> Result<(), ApplicationError> {
        self.commit_skipped_turn(commit)?;
        self.release_owner(commit);
        Ok(())
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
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
        let accepted = reg
            .sessions
            .get(&session.key)
            .filter(|s| {
                s.session_ref() == session && i128::from(event_ms) > i128::from(s.watermark_ms)
            })
            .is_some_and(|_| {
                self.seen_touches
                    .borrow_mut()
                    .insert((key.0.clone(), key.1, tool_id.to_string()))
            });
        accepted.then(|| {
            reg.record_touch(session, touch, event_ms);
            let mut weak = self.weak_focus.borrow_mut();
            let focus = weak.entry(key).or_default();
            *focus = skill_issue_domain::governor::observe_touch(*focus, touch, event_ms);
        });
        Ok(accepted)
    }

    fn load_debounce_mark(
        &self,
        session: &SessionRef,
    ) -> Result<Option<DebounceMark>, ApplicationError> {
        self.fail_debounce.borrow().clone().map_or(Ok(()), Err)?;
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
    ) -> Result<skill_issue_application::ports::LifecycleCommitOutcome, ApplicationError> {
        use skill_issue_application::ports::LifecycleCommitOutcome;
        self.fail_lifecycle.borrow().clone().map_or(Ok(()), Err)?;
        let mut committed = self.committed_lifecycle.borrow_mut();
        let outcome = (!committed.contains(event))
            .then(|| event.apply_to(&mut self.registry.borrow_mut()))
            .transpose()?;
        Ok(
            outcome.map_or(LifecycleCommitOutcome::CommittedReplay, |outcome| {
                let applied = Some(outcome).filter(|value| *value == TransitionOutcome::Applied);
                applied.iter().for_each(|_| committed.push(event.clone()));
                applied.map_or(LifecycleCommitOutcome::Rejected, |_| {
                    LifecycleCommitOutcome::Applied
                })
            }),
        )
    }

    fn list_eligible_skills(
        &self,
        project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        Ok(self.visible_winners(project_root).into_values().collect())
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
    ) -> Result<Option<skill_issue_application::ports::ScopedSkillRoot>, ApplicationError> {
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
        (self.registry.borrow().catalog.revision == revision)
            .then_some(())
            .ok_or_else(|| {
                ApplicationError::SessionBindingConflict("bound catalog revision changed".into())
            })?;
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
        matches!(published, CatalogPublishOutcome::Published { .. })
            .then(|| self.roots.replace(req.roots.clone()));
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
