//! Exact request fixtures. Arranging an answer never observes prior calls.
use super::MemoryStore;
use skill_issue_application::{ApplicationError, ports::PermitAdmission};
use skill_issue_domain::governor::{CommittedPermit, OperationScope};
use skill_issue_domain::session::SessionRef;
use std::cell::RefCell;

pub const FIRST: &str = "39:https://scorer.example.com/v1/systemone|17:systemone-2026-10";
pub const SECOND: &str = "35:https://second.example/v1/systemone|17:systemone-2026-10";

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
