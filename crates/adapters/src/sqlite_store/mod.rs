//! Durable SQLite state adapter.

mod admission;
mod catalog;
mod control;
mod feed;
mod migrate;
mod replay;
mod session;

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, TransactionBehavior};
use serde::{Serialize, de::DeserializeOwned};
use skill_issue_application::{
    ApplicationError,
    ports::{storage::StoreResult, *},
};
use skill_issue_domain::{
    breaker::BreakerState,
    governor::TouchSet,
    session::{CommittedTurnDecision, SessionRef, SessionRegistry, TransitionOutcome},
};

use crate::clock::SystemClock;
pub use control::SessionSkillSettings;
pub use control::{
    ControlAction, ControlRequest, ControlResponse, OperationJob, OperationKind, SkillToggle,
};
pub use feed::{
    FeedReplay, LatencyPercentiles, StateEvent, UiBindingMetadata, UiDashboard, UiSessionSummary,
    UiSkillMetadata, UiSnapshot,
};
pub use replay::{ReplayLoadWriter, WalReplay};
pub use session::pk as session_primary_key;

/// Durable SQLite state. Each operation uses its own configured connection and trusted clock.
#[derive(Clone)]
pub struct SqliteStore {
    path: PathBuf,
    busy_timeout: Duration,
    clock: Arc<dyn ClockPort + Send + Sync>,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore")
            .field("path", &self.path)
            .field("busy_timeout", &self.busy_timeout)
            .finish()
    }
}

impl SqliteStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ApplicationError> {
        Self::open_with_timeout_and_clock(path, Duration::from_millis(2_000), Arc::new(SystemClock))
    }

    pub fn open_with_timeout(
        path: impl Into<PathBuf>,
        busy_timeout: Duration,
    ) -> Result<Self, ApplicationError> {
        Self::open_with_timeout_and_clock(path, busy_timeout, Arc::new(SystemClock))
    }

    pub fn open_with_clock(
        path: impl Into<PathBuf>,
        clock: Arc<dyn ClockPort + Send + Sync>,
    ) -> Result<Self, ApplicationError> {
        Self::open_with_timeout_and_clock(path, Duration::from_millis(2_000), clock)
    }

    pub fn open_with_timeout_and_clock(
        path: impl Into<PathBuf>,
        busy_timeout: Duration,
        clock: Arc<dyn ClockPort + Send + Sync>,
    ) -> Result<Self, ApplicationError> {
        let path = path.into();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|error| ApplicationError::StoreUnavailable(error.to_string()))?;
        }
        let store = Self {
            path,
            busy_timeout,
            clock,
        };
        store.write(|db| {
            let now_ms = store.now_i64();
            migrate::run(db, now_ms)?;
            session::recover(db, now_ms)
        })?;
        migrate::try_finish_cleanup(&store)?;
        Ok(store)
    }

    /// True while post-migration VACUUM/WAL-truncate cleanup is still pending (`R03`).
    pub fn cleanup_pending(&self) -> Result<bool, ApplicationError> {
        self.read(migrate::pending_cleanup)
    }

    /// Retries pending VACUUM/WAL-truncate cleanup, returning true once complete (`R03`).
    pub fn finish_pending_cleanup(&self) -> Result<bool, ApplicationError> {
        migrate::try_finish_cleanup(self)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    pub(super) fn now_i64(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    fn connect(&self) -> Result<Connection, ApplicationError> {
        let db = Connection::open(&self.path).map_err(sql_error)?;
        db.busy_timeout(self.busy_timeout).map_err(sql_error)?;
        let mode: String = db
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(sql_error)?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(ApplicationError::StoreUnavailable(
                "SQLite did not enable WAL".into(),
            ));
        }
        db.execute_batch(
            "PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;
             PRAGMA temp_store = MEMORY; PRAGMA wal_autocheckpoint = 1000;",
        )
        .map_err(sql_error)?;
        #[cfg(test)]
        catalog::observe_queries(&db);
        Ok(db)
    }

    fn transaction<T>(
        &self,
        behavior: TransactionBehavior,
        op: impl FnOnce(&Connection) -> Result<T, ApplicationError>,
    ) -> Result<T, ApplicationError> {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(behavior)
            .map_err(sql_error)?;
        let result = op(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok(result)
    }

    fn write<T>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T, ApplicationError>,
    ) -> Result<T, ApplicationError> {
        self.transaction(TransactionBehavior::Immediate, op)
    }

    fn read<T>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T, ApplicationError>,
    ) -> Result<T, ApplicationError> {
        self.transaction(TransactionBehavior::Deferred, op)
    }

    fn read_at_revision<T>(
        &self,
        revision: u64,
        op: impl FnOnce(&Connection) -> StoreResult<T>,
    ) -> StoreResult<T> {
        self.read(|db| {
            if catalog::revision(db)? != revision {
                return Err(ApplicationError::SessionBindingConflict(
                    "Catalog revision changed".into(),
                ));
            }
            op(db)
        })
    }
}

fn sql_error(error: rusqlite::Error) -> ApplicationError {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    if matches!(
        error.sqlite_error_code(),
        Some(DatabaseCorrupt | NotADatabase)
    ) {
        return ApplicationError::StoreCorrupt(error.to_string());
    }
    ApplicationError::StoreUnavailable(error.to_string())
}

fn encode(value: &impl Serialize) -> Result<String, ApplicationError> {
    serde_json::to_string(value)
        .map_err(|error| ApplicationError::StoreUnavailable(error.to_string()))
}

fn decode<T: DeserializeOwned>(json: &str) -> Result<T, ApplicationError> {
    serde_json::from_str(json).map_err(|error| ApplicationError::StoreCorrupt(error.to_string()))
}

fn rows<T>(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, ApplicationError> {
    db.prepare(sql)
        .map_err(sql_error)?
        .query_map(params, map)
        .map_err(sql_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sql_error)
}

impl SqliteStore {
    fn write_at<A, R>(
        &self,
        arg: &A,
        op: fn(&Connection, &A, i64) -> Result<R, ApplicationError>,
    ) -> Result<R, ApplicationError> {
        self.write(|db| op(db, arg, self.now_i64()))
    }
}

impl StateStorePort for SqliteStore {
    fn record_runtime_telemetry(
        &self,
        target: Option<&SessionRef>,
        observation: RuntimeTelemetry,
    ) -> StoreResult<()> {
        let best_effort = Self {
            busy_timeout: Duration::ZERO,
            ..self.clone()
        };
        best_effort.record_telemetry(target, observation)
    }

    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> StoreResult<PermitAdmission> {
        self.write(|db| admission::admit(db, req, self.clock.as_ref()))
    }

    fn load_breaker(&self, endpoint_key: &str) -> StoreResult<BreakerState> {
        self.read(|db| admission::breaker(db, endpoint_key))
    }

    fn claim_breaker_probe(&self, req: &ClaimProbeRequest) -> StoreResult<Option<ClaimedProbe>> {
        self.write(|db| admission::claim(db, req, self.clock.as_ref()))
    }

    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> StoreResult<FenceResult<BreakerState>> {
        self.write(|db| admission::complete(db, req, self.clock.as_ref()))
    }

    fn load_registry(&self) -> StoreResult<SessionRegistry> {
        self.read(session::registry)
    }

    fn load_session_snapshot(
        &self,
        target: &SessionRef,
        now_ms: u64,
    ) -> StoreResult<Option<SessionSnapshot>> {
        let needs_expiry = self.read(|db| session::has_overdue_load(db, target, self.now_i64()))?;
        if needs_expiry {
            self.write(|db| session::expire_overdue_loads(db, Some(target), self.now_i64()))?;
        }
        self.read(|db| session::snapshot(db, target, now_ms))
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> StoreResult<PromptReservationOutcome> {
        self.write_at(req, |db, req, now_ms| {
            let outcome = session::reserve(db, req, now_ms)?;
            feed::telemetry::reservation(db, req, &outcome, now_ms)?;
            Ok(outcome)
        })
    }

    fn claim_prompt_owner(&self, req: &ClaimPromptOwnerRequest) -> StoreResult<PromptOwnerOutcome> {
        self.write_at(req, session::claim_owner)
    }

    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> StoreResult<()> {
        self.write_at(commit, session::finish)
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> StoreResult<FenceResult<CommittedTurnDecision>> {
        self.write_at(commit, session::score)
    }

    fn commit_skipped_turn(&self, commit: &SkippedTurnCommit) -> StoreResult<FenceResult<()>> {
        self.write_at(commit, session::skip)
    }

    fn record_workspace_touch(
        &self,
        target: &SessionRef,
        tool_id: &str,
        touch: TouchSet,
        event_ms: u64,
    ) -> StoreResult<bool> {
        self.write(|db| session::touch(db, target, tool_id, touch, event_ms, self.now_i64()))
    }

    fn load_debounce_mark(&self, target: &SessionRef) -> StoreResult<Option<DebounceMark>> {
        self.read(|db| session::load_debounce(db, target))
    }

    fn stage_load_request(&self, commit: &LoadStageCommit) -> StoreResult<LoadStageOutcome> {
        self.write_at(commit, session::stage_load)
    }

    fn apply_load_terminal_report(
        &self,
        commit: &LoadTerminalCommit,
    ) -> StoreResult<TransitionOutcome> {
        self.write_at(commit, session::terminal)
    }

    fn apply_native_read_event(&self, commit: &NativeReadCommit) -> StoreResult<TransitionOutcome> {
        self.write_at(commit, session::native_read)
    }

    fn apply_lifecycle(&self, event: &LifecycleTransition) -> StoreResult<LifecycleCommitOutcome> {
        self.write_at(event, session::lifecycle)
    }

    fn list_eligible_skills(&self, project_root: &str) -> StoreResult<Vec<IndexedSkillRecord>> {
        self.read(|db| catalog::eligible(db, project_root))
    }

    fn list_eligible_skills_with_revision(
        &self,
        project_root: &str,
    ) -> StoreResult<(u64, Vec<RetrievalSkill>)> {
        self.read(|db| catalog::current(db, project_root, true))
    }

    fn list_pull_skills_with_revision(
        &self,
        project_root: &str,
    ) -> StoreResult<(u64, Vec<RetrievalSkill>)> {
        self.read(|db| catalog::current(db, project_root, false))
    }

    fn list_skill_roots(&self) -> StoreResult<Vec<ScopedSkillRoot>> {
        self.read(catalog::roots)
    }

    fn list_skill_issues(&self, scope_root_id: Option<&str>) -> StoreResult<Vec<SkillIssueRecord>> {
        self.list_skill_issues(scope_root_id)
    }

    fn query_lexical_candidates(
        &self,
        project_root: &str,
        query: &str,
    ) -> StoreResult<Vec<LexicalCandidateHit>> {
        self.read(|db| catalog::query_scoped(db, project_root, query, true))
    }

    fn query_lexical_candidates_at_revision(
        &self,
        project_root: &str,
        query: &str,
        expected_revision: u64,
    ) -> StoreResult<Vec<LexicalCandidateHit>> {
        self.read_at_revision(expected_revision, |db| {
            catalog::query_scoped(db, project_root, query, true)
        })
    }

    fn list_pull_skills_at_revision(
        &self,
        project_root: &str,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>> {
        self.read_at_revision(revision, |db| catalog::winners(db, project_root, false))
    }

    fn query_pull_lexical_candidates_at_revision(
        &self,
        project_root: &str,
        query: &str,
        expected_revision: u64,
    ) -> StoreResult<Vec<LexicalCandidateHit>> {
        self.read_at_revision(expected_revision, |db| {
            catalog::query_scoped(db, project_root, query, false)
        })
    }

    fn load_skill_record(
        &self,
        project_root: &str,
        skill_id: &str,
    ) -> StoreResult<Option<IndexedSkillRecord>> {
        self.read(|db| catalog::record(db, project_root, skill_id))
    }

    fn load_skill_root(&self, scope_root_id: &str) -> StoreResult<Option<ScopedSkillRoot>> {
        self.read(|db| catalog::root(db, scope_root_id))
    }

    fn list_eligible_skills_at_revision(
        &self,
        project_root: &str,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>> {
        self.read_at_revision(revision, |db| catalog::winners(db, project_root, true))
    }

    fn list_session_skills_at_revision(
        &self,
        session: &SessionRef,
        revision: u64,
    ) -> StoreResult<Vec<RetrievalSkill>> {
        self.read(|db| control::session_skills(db, session, revision))
    }

    fn hydrate_winners_at_revision(
        &self,
        project_root: &str,
        revision: u64,
        keys: &[skill_issue_domain::session::SkillKey],
    ) -> StoreResult<Vec<IndexedSkillRecord>> {
        self.read_at_revision(revision, |db| catalog::hydrate(db, project_root, keys))
    }

    fn publish_catalog_atomic(
        &self,
        req: &CatalogPublishRequest,
    ) -> StoreResult<CatalogPublishOutcome> {
        if self.read(catalog::revision)? != req.expected_revision {
            return Ok(CatalogPublishOutcome::RevisionConflict);
        }
        let search = catalog::prepare(req)?;
        self.write(|db| catalog::publish(db, req, &search, self.now_ms()))
    }

    fn health_check(&self) -> StoreResult<StoreHealth> {
        self.read(catalog::health)
    }
}
