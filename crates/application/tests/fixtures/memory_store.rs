//! Deterministic in-memory `StateStorePort` and `ScorerCachePort` fakes.

use std::cell::RefCell;
use std::collections::BTreeMap;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    CacheLookupError, IndexedSkillRecord, LexicalCandidateHit, ScorerCachePort, SkillIssueRecord,
    StateStorePort, StoreHealth,
};
use skill_issue_domain::breaker::BreakerState;
use skill_issue_domain::governor::{AbstractCacheKey, CacheBatch, DebitLedger};
use skill_issue_domain::session::{ActiveCatalog, SessionKey, SessionRegistry};

#[derive(Default)]
pub struct MemoryStore {
    pub registry: RefCell<SessionRegistry>,
    pub ledger: RefCell<DebitLedger>,
    pub breakers: RefCell<BTreeMap<String, BreakerState>>,
    pub skills: RefCell<Vec<IndexedSkillRecord>>,
    pub lexical_hits: RefCell<Vec<LexicalCandidateHit>>,
    pub debounce: RefCell<BTreeMap<SessionKey, (String, u64)>>,
    pub issues: RefCell<BTreeMap<String, Vec<SkillIssueRecord>>>,
    pub fail_load_registry: RefCell<Option<ApplicationError>>,
}

impl MemoryStore {
    pub fn with_catalog(skills: Vec<IndexedSkillRecord>, catalog: ActiveCatalog) -> Self {
        Self {
            registry: RefCell::new(SessionRegistry::new(catalog)),
            skills: RefCell::new(skills),
            ..Self::default()
        }
    }
}

impl StateStorePort for MemoryStore {
    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError> {
        if let Some(err) = self.fail_load_registry.borrow().clone() {
            return Err(err);
        }
        Ok(self.registry.borrow().clone())
    }

    fn save_registry(&self, registry: &SessionRegistry) -> Result<(), ApplicationError> {
        *self.registry.borrow_mut() = registry.clone();
        Ok(())
    }

    fn load_ledger(&self) -> Result<DebitLedger, ApplicationError> {
        Ok(self.ledger.borrow().clone())
    }

    fn save_ledger(&self, ledger: &DebitLedger) -> Result<(), ApplicationError> {
        *self.ledger.borrow_mut() = ledger.clone();
        Ok(())
    }

    fn load_breaker(&self, endpoint_key: &str) -> Result<BreakerState, ApplicationError> {
        Ok(self
            .breakers
            .borrow()
            .get(endpoint_key)
            .cloned()
            .unwrap_or_else(BreakerState::closed))
    }

    fn save_breaker(
        &self,
        endpoint_key: &str,
        state: &BreakerState,
    ) -> Result<(), ApplicationError> {
        self.breakers
            .borrow_mut()
            .insert(endpoint_key.to_string(), state.clone());
        Ok(())
    }

    fn list_eligible_skills(
        &self,
        _project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        Ok(self.skills.borrow().clone())
    }

    fn query_lexical_candidates(
        &self,
        _project_root: &str,
        _query: &str,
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

    fn replace_catalog(
        &self,
        records: Vec<IndexedSkillRecord>,
        _catalog: &ActiveCatalog,
    ) -> Result<(), ApplicationError> {
        *self.skills.borrow_mut() = records;
        Ok(())
    }

    fn load_debounce_mark(
        &self,
        session: &SessionKey,
    ) -> Result<Option<(String, u64)>, ApplicationError> {
        Ok(self.debounce.borrow().get(session).cloned())
    }

    fn record_debounce_mark(
        &self,
        session: &SessionKey,
        batch_key: &str,
        admitted_ms: u64,
    ) -> Result<(), ApplicationError> {
        self.debounce
            .borrow_mut()
            .insert(session.clone(), (batch_key.to_string(), admitted_ms));
        Ok(())
    }

    fn record_validation_issues(
        &self,
        root_id: &str,
        issues: &[SkillIssueRecord],
    ) -> Result<(), ApplicationError> {
        self.issues
            .borrow_mut()
            .insert(root_id.to_string(), issues.to_vec());
        Ok(())
    }

    fn health_check(&self) -> Result<StoreHealth, ApplicationError> {
        let issues: usize = self.issues.borrow().values().map(Vec::len).sum();
        Ok(StoreHealth {
            wal_and_fts_ok: true,
            catalog_revision: self.registry.borrow().catalog.revision,
            indexed_skills: self.skills.borrow().len(),
            issue_count: issues,
        })
    }
}

#[derive(Default)]
pub struct MemoryCache {
    pub entries: RefCell<Vec<CacheBatch>>,
    pub get_calls: RefCell<usize>,
    pub put_calls: RefCell<usize>,
    pub fail_reads: RefCell<bool>,
}

impl ScorerCachePort for MemoryCache {
    fn get_cached_batch(
        &self,
        key: &AbstractCacheKey,
    ) -> Result<Option<CacheBatch>, CacheLookupError> {
        *self.get_calls.borrow_mut() += 1;
        if *self.fail_reads.borrow() {
            return Err(CacheLookupError {
                detail: "corrupt cache".into(),
            });
        }
        Ok(self
            .entries
            .borrow()
            .iter()
            .find(|b| b.key == *key)
            .cloned())
    }

    fn put_cached_batch(&self, batch: &CacheBatch) -> Result<(), CacheLookupError> {
        *self.put_calls.borrow_mut() += 1;
        self.entries.borrow_mut().push(batch.clone());
        Ok(())
    }
}
