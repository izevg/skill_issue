use std::{cell::RefCell, collections::BTreeMap};

use skill_issue_application::{
    ApplicationError,
    ports::{
        BreakerFinalizeRequest, CatalogPublishOutcome, CatalogPublishRequest, ClaimProbeRequest,
        ClaimedProbe, DebounceMark, FenceResult, IndexedSkillRecord, LexicalCandidateHit,
        LifecycleCommitOutcome, LifecycleTransition, LoadStageCommit, LoadStageOutcome,
        LoadTerminalCommit, NativeReadCommit, PermitAdmission, PostDebitRequest,
        PromptReservationOutcome, ReservePromptRequest, ScopedSkillRoot, ScoredTurnCommit,
        SessionSnapshot, SkippedTurnCommit, StateStorePort, StoreHealth,
    },
};
use skill_issue_domain::{
    breaker::BreakerState,
    governor::TouchSet,
    retrieval::LexicalEvidence,
    session::{SessionRef, SessionRegistry, SkillKey, TransitionOutcome},
};

use super::{BODY, CATALOG, Error, PROJECT, SKILL, fs, session, unused_port};

pub struct Store {
    records: BTreeMap<(String, String), IndexedSkillRecord>,
    roots: BTreeMap<String, ScopedSkillRoot>,
    pub session: SessionRef,
    pub staged: RefCell<Vec<LoadStageCommit>>,
    pub lifecycle: RefCell<Vec<LifecycleTransition>>,
}

impl Store {
    pub fn new(root: ScopedSkillRoot) -> Result<Self, Error> {
        Ok(Self {
            records: BTreeMap::from([((PROJECT.into(), SKILL.into()), record())]),
            roots: BTreeMap::from([(root.scope_root_id.clone(), root)]),
            session: session()?,
            staged: RefCell::default(),
            lifecycle: RefCell::default(),
        })
    }
}

impl StateStorePort for Store {
    fn load_breaker(&self, _endpoint_key: &str) -> Result<BreakerState, ApplicationError> {
        Ok(BreakerState::closed())
    }

    fn load_session_snapshot(
        &self,
        key: &SessionRef,
        _now: u64,
    ) -> Result<Option<SessionSnapshot>, ApplicationError> {
        Ok((key == &self.session).then(|| SessionSnapshot {
            session: self.session.clone(),
            catalog_revision: 2,
            last_applied_turn_seq: 0,
            focus: None,
            has_material_delta: false,
            weak_touch_mask: 0,
            anchor: None,
            reset_pending: false,
            bindings: vec![],
        }))
    }

    fn stage_load_request(
        &self,
        req: &LoadStageCommit,
    ) -> Result<LoadStageOutcome, ApplicationError> {
        self.staged.borrow_mut().push(req.clone());
        Ok(LoadStageOutcome::Staged)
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
        Ok(self
            .records
            .iter()
            .filter(|((scope, _), _)| project == scope)
            .map(|(_, record)| record.clone())
            .collect())
    }

    fn list_eligible_skills_at_revision(
        &self,
        project: &str,
        _revision: u64,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        self.list_eligible_skills(project)
    }

    fn query_lexical_candidates(
        &self,
        project: &str,
        query: &str,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        Ok(self
            .records
            .get(&(project.into(), query.into()))
            .map(|record| LexicalCandidateHit {
                record: record.clone(),
                evidence: LexicalEvidence {
                    bm25: -3.0,
                    project_scope_match: true,
                    active_continuity: false,
                    active_prereq: false,
                },
            })
            .into_iter()
            .collect())
    }

    fn load_skill_record(
        &self,
        project: &str,
        skill: &str,
    ) -> Result<Option<IndexedSkillRecord>, ApplicationError> {
        Ok(self.records.get(&(project.into(), skill.into())).cloned())
    }

    fn load_skill_root(&self, root: &str) -> Result<Option<ScopedSkillRoot>, ApplicationError> {
        Ok(self.roots.get(root).cloned())
    }

    fn health_check(&self) -> Result<StoreHealth, ApplicationError> {
        Ok(StoreHealth {
            wal_and_fts_ok: true,
            catalog_revision: 2,
            indexed_skills: self.records.len(),
            issue_count: 0,
        })
    }

    fn admit_and_consume_post_permit(
        &self,
        _req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError> {
        Err(unused_port())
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
        Err(unused_port())
    }
    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError> {
        Err(unused_port())
    }
    fn reserve_and_claim_prompt(
        &self,
        _req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        Err(unused_port())
    }
    fn finish_prompt(&self, _req: &SkippedTurnCommit) -> Result<(), ApplicationError> {
        Err(unused_port())
    }
    fn commit_scored_turn(
        &self,
        _req: &ScoredTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        Err(unused_port())
    }
    fn commit_skipped_turn(
        &self,
        _req: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        Err(unused_port())
    }
    fn record_workspace_touch(
        &self,
        _session: &SessionRef,
        _id: &str,
        _touch: TouchSet,
        _time: u64,
    ) -> Result<bool, ApplicationError> {
        Err(unused_port())
    }
    fn load_debounce_mark(
        &self,
        _session: &SessionRef,
    ) -> Result<Option<DebounceMark>, ApplicationError> {
        Err(unused_port())
    }
    fn apply_load_terminal_report(
        &self,
        _req: &LoadTerminalCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        Err(unused_port())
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

fn record() -> IndexedSkillRecord {
    IndexedSkillRecord {
        key: SkillKey::new("global", SKILL, CATALOG),
        rel_path: fs::SKILL_PATH.into(),
        scope_priority: 10,
        name: "SQL optimization".into(),
        description: "Optimize SQL".into(),
        version: "1.0.0".into(),
        keywords: vec!["sql".into()],
        tags: vec![],
        requires: vec![],
        conflicts_with: vec![],
        workflow_only: false,
        pinned: false,
        muted: false,
        digest: format!("sha256:{}", fs::FILE_SHA),
        bytes: BODY.len() as u64,
        available: true,
        token_estimate: 9,
        resource_count: 2,
        resources: fs::resources(),
    }
}
