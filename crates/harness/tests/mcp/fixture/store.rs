use std::{cell::RefCell, collections::BTreeMap};

use skill_issue_application::{
    ApplicationError,
    ports::{
        BindingSnapshot, BreakerFinalizeRequest, CatalogPublishOutcome, CatalogPublishRequest,
        ClaimProbeRequest, ClaimPromptOwnerRequest, ClaimedProbe, DebounceMark, FenceResult,
        IndexedSkillRecord, LexicalCandidateHit, LifecycleCommitOutcome, LifecycleTransition,
        LoadStageCommit, LoadStageOutcome, LoadTerminalCommit, NativeReadCommit, PermitAdmission,
        PostDebitRequest, PromptOwnerOutcome, PromptReservationOutcome, ReservePromptRequest,
        RetrievalSkill, ScopedSkillRoot, ScoredTurnCommit, SessionSnapshot, SkippedTurnCommit,
        StateStorePort, StoreHealth,
    },
};
use skill_issue_domain::{
    activation::PackReason,
    breaker::BreakerState,
    governor::{CommittedPermit, TouchSet},
    session::{CommittedTurnDecision, SessionRef, SessionRegistry, SkillKey, TransitionOutcome},
};

use super::{CATALOG, Error, PROJECT, SKILL, session, unused_port};

mod catalog;
mod setup;
use catalog::{CatalogRoutes, Mode};

pub struct Store {
    routes: CatalogRoutes,
    records: BTreeMap<String, IndexedSkillRecord>,
    roots: BTreeMap<String, ScopedSkillRoot>,
    pub session: SessionRef,
    pub snapshot_generation: u64,
    pub stage_outcome: LoadStageOutcome,
    pub bindings: Vec<BindingSnapshot>,
    pub prompt_failure: Option<ApplicationError>,
    pub scored_decision: FenceResult<CommittedTurnDecision>,
    pub breaker: BreakerState,
    pub healthy: bool,
    pub delivery_tokens: Vec<(SessionRef, String)>,
    pub token_sessions: BTreeMap<String, SessionRef>,
    pub token_error: Option<ApplicationError>,
    pub prompts: RefCell<Vec<ReservePromptRequest>>,
    pub touches: RefCell<Vec<(String, TouchSet)>>,
    pub staged: RefCell<Vec<LoadStageCommit>>,
    pub terminals: RefCell<Vec<LoadTerminalCommit>>,
    pub lifecycle: RefCell<Vec<LifecycleTransition>>,
}

impl Store {
    pub fn new(root: ScopedSkillRoot) -> Result<Self, Error> {
        let mut store = Self {
            routes: BTreeMap::new(),
            records: BTreeMap::from([(SKILL.into(), setup::record())]),
            roots: BTreeMap::from([(root.scope_root_id.clone(), root)]),
            session: session()?,
            snapshot_generation: 1,
            stage_outcome: LoadStageOutcome::Staged,
            bindings: vec![],
            prompt_failure: None,
            scored_decision: FenceResult::Accepted(CommittedTurnDecision {
                required: vec![SkillKey::new("global", SKILL, CATALOG)],
                optional: Vec::new(),
                frame: format!(
                    "Relevant skills:\n- Required: {SKILL} \u{2014} SQL optimization\nLoad with load_skill(skill_id).\n"
                ),
                reason: PackReason::PackedFull,
            }),
            breaker: BreakerState::closed(),
            healthy: true,
            delivery_tokens: Vec::new(),
            token_sessions: BTreeMap::new(),
            token_error: None,
            prompts: RefCell::default(),
            touches: RefCell::default(),
            staged: RefCell::default(),
            terminals: RefCell::default(),
            lifecycle: RefCell::default(),
        };
        store.refresh_routes();
        Ok(store)
    }
}

impl StateStorePort for Store {
    fn load_breaker(&self, _endpoint_key: &str) -> Result<BreakerState, ApplicationError> {
        Ok(self.breaker.clone())
    }

    fn load_session_snapshot(
        &self,
        key: &SessionRef,
        _now: u64,
    ) -> Result<Option<SessionSnapshot>, ApplicationError> {
        Ok((key == &self.session).then(|| SessionSnapshot {
            session: self.session.with_generation(self.snapshot_generation),
            catalog_revision: 2,
            last_applied_turn_seq: 0,
            focus: None,
            has_material_delta: false,
            weak_touch_mask: 0,
            anchor: None,
            reset_pending: false,
            bindings: self.bindings.clone(),
        }))
    }

    fn stage_load_request(
        &self,
        req: &LoadStageCommit,
    ) -> Result<LoadStageOutcome, ApplicationError> {
        self.staged.borrow_mut().push(req.clone());
        Ok(self.stage_outcome)
    }

    fn apply_lifecycle(
        &self,
        event: &LifecycleTransition,
    ) -> Result<LifecycleCommitOutcome, ApplicationError> {
        self.lifecycle.borrow_mut().push(event.clone());
        Ok(LifecycleCommitOutcome::Applied)
    }

    fn list_eligible_skills(
        &self,
        project: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        Ok(self.route(project, 2, Mode::Pull)?.to_vec())
    }

    fn list_eligible_skills_with_revision(
        &self,
        project: &str,
    ) -> Result<(u64, Vec<RetrievalSkill>), ApplicationError> {
        Ok((2, self.projection(project, 2, Mode::Semantic)?))
    }

    fn list_pull_skills_with_revision(
        &self,
        project: &str,
    ) -> Result<(u64, Vec<RetrievalSkill>), ApplicationError> {
        Ok((2, self.projection(project, 2, Mode::Pull)?))
    }

    fn list_skill_roots(&self) -> Result<Vec<ScopedSkillRoot>, ApplicationError> {
        Ok(self.roots.values().cloned().collect())
    }

    fn list_eligible_skills_at_revision(
        &self,
        project: &str,
        revision: u64,
    ) -> Result<Vec<RetrievalSkill>, ApplicationError> {
        self.projection(project, revision, Mode::Semantic)
    }

    fn list_pull_skills_at_revision(
        &self,
        project: &str,
        revision: u64,
    ) -> Result<Vec<RetrievalSkill>, ApplicationError> {
        self.projection(project, revision, Mode::Pull)
    }

    fn list_session_skills_at_revision(
        &self,
        session: &SessionRef,
        revision: u64,
    ) -> Result<Vec<RetrievalSkill>, ApplicationError> {
        self.projection(&session.scope.project_root, revision, Mode::Session)
    }

    fn query_lexical_candidates(
        &self,
        project: &str,
        query: &str,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        self.evidence(project, query, 2, Mode::Semantic)
    }

    fn query_lexical_candidates_at_revision(
        &self,
        project: &str,
        query: &str,
        expected_revision: u64,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        self.evidence(project, query, expected_revision, Mode::Semantic)
    }

    fn query_pull_lexical_candidates_at_revision(
        &self,
        project: &str,
        query: &str,
        expected_revision: u64,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        self.evidence(project, query, expected_revision, Mode::Pull)
    }

    fn hydrate_winners_at_revision(
        &self,
        project: &str,
        revision: u64,
        keys: &[SkillKey],
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        let records = self.route(project, revision, Mode::Payload)?;
        keys.iter()
            .map(|key| {
                records
                    .iter()
                    .find(|r| &r.key == key)
                    .cloned()
                    .ok_or_else(unused_port)
            })
            .collect()
    }

    fn load_skill_record(
        &self,
        project: &str,
        skill: &str,
    ) -> Result<Option<IndexedSkillRecord>, ApplicationError> {
        Ok(self
            .route(project, 2, Mode::Payload)?
            .iter()
            .find(|record| record.key.skill_id == skill)
            .cloned())
    }

    fn load_skill_root(&self, root: &str) -> Result<Option<ScopedSkillRoot>, ApplicationError> {
        Ok(self.roots.get(root).cloned())
    }

    fn health_check(&self) -> Result<StoreHealth, ApplicationError> {
        Ok(StoreHealth {
            wal_and_fts_ok: self.healthy,
            catalog_revision: 2,
            indexed_skills: self.records.len(),
            issue_count: 0,
            alias_set_digest: String::new(),
        })
    }

    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError> {
        Ok(PermitAdmission::Admitted(CommittedPermit {
            id: 1,
            scope: req.grant.scope.clone(),
            charged_ms: req.grant.now_ms,
            consumed: true,
        }))
    }
    fn claim_breaker_probe(
        &self,
        _req: &ClaimProbeRequest,
    ) -> Result<Option<ClaimedProbe>, ApplicationError> {
        Err(unused_port())
    }
    fn finalize_breaker_outcome(
        &self,
        _req: &BreakerFinalizeRequest,
    ) -> Result<FenceResult<BreakerState>, ApplicationError> {
        Ok(FenceResult::Accepted(BreakerState::closed()))
    }
    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError> {
        Err(unused_port())
    }
    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        self.prompts.borrow_mut().push(req.clone());
        let snapshot = self
            .load_session_snapshot(&req.session, 0)?
            .ok_or_else(unused_port)?;
        self.prompt_failure.clone().map_or_else(
            || {
                Ok(PromptReservationOutcome::Reserved {
                    turn_seq: 1,
                    catalog_revision: 2,
                    owner_token: req.owner_token.clone(),
                    snapshot: Box::new(snapshot),
                })
            },
            Err,
        )
    }
    fn claim_prompt_owner(
        &self,
        _req: &ClaimPromptOwnerRequest,
    ) -> Result<PromptOwnerOutcome, ApplicationError> {
        Ok(PromptOwnerOutcome::Claimed)
    }
    fn finish_prompt(&self, _req: &SkippedTurnCommit) -> Result<(), ApplicationError> {
        Ok(())
    }
    fn commit_scored_turn(
        &self,
        _req: &ScoredTurnCommit,
    ) -> Result<FenceResult<CommittedTurnDecision>, ApplicationError> {
        Ok(self.scored_decision.clone())
    }
    fn commit_skipped_turn(
        &self,
        _req: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        Ok(FenceResult::Accepted(()))
    }
    fn record_workspace_touch(
        &self,
        _session: &SessionRef,
        id: &str,
        touch: TouchSet,
        _time: u64,
    ) -> Result<bool, ApplicationError> {
        self.touches.borrow_mut().push((id.into(), touch));
        Ok(true)
    }
    fn load_debounce_mark(
        &self,
        _session: &SessionRef,
    ) -> Result<Option<DebounceMark>, ApplicationError> {
        Ok(None)
    }
    fn apply_load_terminal_report(
        &self,
        req: &LoadTerminalCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        self.terminals.borrow_mut().push(req.clone());
        Ok(TransitionOutcome::Applied)
    }
    fn ensure_session_delivery_token(
        &self,
        session: &SessionRef,
        _now_ms: u64,
    ) -> Result<Option<String>, ApplicationError> {
        if let Some(error) = &self.token_error {
            return Err(error.clone());
        }
        Ok(self
            .delivery_tokens
            .iter()
            .find(|(key, _)| key == session)
            .map(|(_, token)| token.clone()))
    }
    fn resolve_session_delivery_token(
        &self,
        token: &str,
        _now_ms: u64,
    ) -> Result<Option<SessionRef>, ApplicationError> {
        Ok(self.token_sessions.get(token).cloned())
    }
    fn apply_native_read_event(
        &self,
        _req: &NativeReadCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        Err(unused_port())
    }
    fn publish_catalog_atomic(
        &self,
        _req: &CatalogPublishRequest,
    ) -> Result<CatalogPublishOutcome, ApplicationError> {
        Err(unused_port())
    }
}
