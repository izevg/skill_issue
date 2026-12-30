//! Exact request fixtures. Arranging an answer never observes prior calls.
use super::MemoryStore;
use crate::fixtures::PROJECT_ROOT;
use skill_issue_application::{
    ApplicationError,
    ports::{IndexedSkillRecord, LexicalCandidateHit, PermitAdmission, RetrievalSkill},
};
use skill_issue_domain::governor::{CommittedPermit, OperationScope};
use skill_issue_domain::session::SessionRef;
use std::cell::RefCell;

pub const FIRST: &str = "26:https://scorer.example.com|17:systemone-2026-10";
pub const SECOND: &str = "22:https://second.example|17:systemone-2026-10";

pub struct Routes<K, V>(RefCell<Vec<(K, V)>>);

impl<K, V> Default for Routes<K, V> {
    fn default() -> Self {
        Self(RefCell::new(Vec::new()))
    }
}

impl<K: PartialEq + std::fmt::Debug, V: Clone> Routes<K, V> {
    pub fn set(&self, key: K, value: V) {
        let mut routes = self.0.borrow_mut();
        routes.retain(|(old, _)| old != &key);
        routes.push((key, value));
    }

    pub(super) fn try_answer(&self, key: &K) -> Option<V> {
        self.0
            .borrow()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    pub(super) fn answer(&self, key: K) -> V {
        self.0
            .borrow()
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| {
                panic!("Unregistered fixture request {key:?}"); // test-panic: fail visibly on an unplanned request
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetrievalMode {
    Semantic,
    Pull,
}

type Evidence = Result<Vec<LexicalCandidateHit>, ApplicationError>;
pub(super) type EvidenceTable = Routes<(String, u64, RetrievalMode), Evidence>;

pub(super) fn stale() -> ApplicationError {
    ApplicationError::SessionBindingConflict("Catalog revision changed".into())
}

pub type Admission = Result<PermitAdmission, ApplicationError>;
pub type DebitKey = (String, OperationScope, u64);

pub fn prompt(session: &SessionRef, turn_seq: u64) -> OperationScope {
    OperationScope::PromptTurn {
        session_id: session.key.canonical_session_id(),
        turn_seq,
    }
}

pub fn doctor(operation_id: &str) -> OperationScope {
    OperationScope::DoctorProbe {
        operation_id: operation_id.into(),
    }
}

pub fn search(operation_id: &str) -> OperationScope {
    OperationScope::UnboundSearch {
        operation_id: operation_id.into(),
    }
}

pub fn bound(session: &SessionRef, operation_id: &str) -> OperationScope {
    OperationScope::BoundSearch {
        session_id: session.key.canonical_session_id(),
        operation_id: operation_id.into(),
        turn_seq: None,
    }
}

impl MemoryStore {
    pub fn with_catalog(
        skills: Vec<skill_issue_application::ports::IndexedSkillRecord>,
        catalog: skill_issue_domain::session::ActiveCatalog,
    ) -> Self {
        let revision = catalog.revision;
        let store = Self {
            registry: RefCell::new(skill_issue_domain::session::SessionRegistry::new(catalog)),
            skills: RefCell::new(skills.clone()),
            roots: RefCell::new(vec![crate::fixtures::global_root()]),
            wal_and_fts_ok: RefCell::new(true),
            ..Self::default()
        };
        store.breakers.set(
            FIRST.into(),
            skill_issue_domain::breaker::BreakerState::closed(),
        );
        store.catalog_route(revision, RetrievalMode::Semantic, &skills);
        store.catalog_route(revision, RetrievalMode::Pull, &skills);
        store
    }

    pub fn catalog_route(&self, rev: u64, mode: RetrievalMode, records: &[IndexedSkillRecord]) {
        let key = (PROJECT_ROOT.to_owned(), rev, mode);
        self.revisions
            .set(key.clone(), self.register_payloads(rev, records));
        self.evidence.set(key, Ok(Vec::new()));
    }

    fn register_payloads(&self, rev: u64, records: &[IndexedSkillRecord]) -> Vec<RetrievalSkill> {
        records
            .iter()
            .map(|r| {
                self.payloads
                    .set((PROJECT_ROOT.into(), rev, r.key.clone()), r.clone());
                RetrievalSkill::from(r)
            })
            .collect()
    }

    pub fn session_route(&self, session: &SessionRef, rev: u64, records: &[IndexedSkillRecord]) {
        self.session_revisions
            .set((session.clone(), rev), self.register_payloads(rev, records));
    }

    pub fn semantic_conflict(&self, rev: u64) {
        self.evidence.set(
            (PROJECT_ROOT.into(), rev, RetrievalMode::Semantic),
            Err(stale()),
        );
    }

    pub fn lexical_hits(&self, rev: u64, mode: RetrievalMode, hits: Vec<LexicalCandidateHit>) {
        self.evidence
            .set((PROJECT_ROOT.into(), rev, mode), Ok(hits));
    }

    pub(super) fn lexical_reply(
        &self,
        project: &str,
        query: &str,
        rev: u64,
        mode: RetrievalMode,
    ) -> Evidence {
        self.lexical_queries.borrow_mut().push(query.to_owned());
        self.evidence
            .try_answer(&(project.into(), rev, mode))
            .ok_or_else(stale)?
    }

    pub fn healthy_empty() -> Self {
        Self::with_catalog(
            Vec::new(),
            skill_issue_domain::session::ActiveCatalog::default(),
        )
    }

    pub fn publisher() -> Self {
        let store = Self::default();
        store.publications.set(
            (0, 1),
            skill_issue_application::ports::CatalogPublishOutcome::Published { revision: 1 },
        );
        store
    }

    pub fn permit_count_for(&self, endpoint_key: &str) -> usize {
        self.admit_calls
            .borrow()
            .iter()
            .filter(|req| req.endpoint_key == endpoint_key)
            .count()
    }

    pub fn allow_turn(&self, session: &SessionRef, id: &str, seq: u64, now_ms: u64) {
        self.reserve(id, seq, super::prompt::snapshot(session));
        self.debounce.set(session.clone(), Ok(None));
        let key = (session.clone(), id.to_owned(), seq);
        self.skips
            .set(key.clone(), super::FenceResult::Accepted(()));
        self.scores.set(
            key,
            super::FenceResult::Accepted(super::CommittedTurnDecision {
                required: vec![],
                optional: vec![],
                frame: String::new(),
                reason: skill_issue_domain::activation::PackReason::Abstention,
            }),
        );
        self.owners.set(
            (session.clone(), id.into()),
            super::PromptOwnerOutcome::Claimed,
        );
        self.permit(FIRST, prompt(session, seq), 1, seq, now_ms);
    }

    pub fn permit(
        &self,
        endpoint: &str,
        scope: OperationScope,
        required: u64,
        id: u64,
        charged_ms: u64,
    ) {
        self.completions.set(
            (endpoint.into(), 0),
            super::FenceResult::Accepted(super::BreakerState::closed()),
        );
        let grant = CommittedPermit {
            id,
            charged_ms,
            scope: scope.clone(),
            consumed: true,
        };
        self.admissions.set(
            (endpoint.into(), scope, required),
            Ok(PermitAdmission::Admitted(grant)),
        );
    }
}
