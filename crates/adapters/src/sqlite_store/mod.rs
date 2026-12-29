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
use skill_issue_application::{ApplicationError, ports::*};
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
    ) -> Result<(), ApplicationError> {
        let best_effort = Self {
            busy_timeout: Duration::ZERO,
            ..self.clone()
        };
        best_effort.record_telemetry(target, observation)
    }

    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError> {
        self.write(|db| admission::admit(db, req, self.clock.as_ref()))
    }

    fn load_breaker(&self, endpoint_key: &str) -> Result<BreakerState, ApplicationError> {
        self.read(|db| admission::breaker(db, endpoint_key))
    }

    fn claim_breaker_probe(
        &self,
        req: &ClaimProbeRequest,
    ) -> Result<Option<ClaimedProbe>, ApplicationError> {
        self.write(|db| admission::claim(db, req, self.clock.as_ref()))
    }

    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> Result<FenceResult<BreakerState>, ApplicationError> {
        self.write(|db| admission::complete(db, req, self.clock.as_ref()))
    }

    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError> {
        self.read(session::registry)
    }

    fn load_session_snapshot(
        &self,
        target: &SessionRef,
        now_ms: u64,
    ) -> Result<Option<SessionSnapshot>, ApplicationError> {
        let needs_expiry = self.read(|db| session::has_overdue_load(db, target, self.now_i64()))?;
        if needs_expiry {
            self.write(|db| session::expire_overdue_loads(db, Some(target), self.now_i64()))?;
        }
        self.read(|db| session::snapshot(db, target, now_ms))
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        self.write_at(req, |db, req, now_ms| {
            let outcome = session::reserve(db, req, now_ms)?;
            feed::telemetry::reservation(db, req, &outcome, now_ms)?;
            Ok(outcome)
        })
    }

    fn claim_prompt_owner(
        &self,
        req: &ClaimPromptOwnerRequest,
    ) -> Result<PromptOwnerOutcome, ApplicationError> {
        self.write_at(req, session::claim_owner)
    }

    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> Result<(), ApplicationError> {
        self.write_at(commit, session::finish)
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> Result<FenceResult<CommittedTurnDecision>, ApplicationError> {
        self.write_at(commit, session::score)
    }

    fn commit_skipped_turn(
        &self,
        commit: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        self.write_at(commit, session::skip)
    }

    fn record_workspace_touch(
        &self,
        target: &SessionRef,
        tool_id: &str,
        touch: TouchSet,
        event_ms: u64,
    ) -> Result<bool, ApplicationError> {
        self.write(|db| session::touch(db, target, tool_id, touch, event_ms, self.now_i64()))
    }

    fn load_debounce_mark(
        &self,
        target: &SessionRef,
    ) -> Result<Option<DebounceMark>, ApplicationError> {
        self.read(|db| session::load_debounce(db, target))
    }

    fn stage_load_request(
        &self,
        commit: &LoadStageCommit,
    ) -> Result<LoadStageOutcome, ApplicationError> {
        self.write_at(commit, session::stage_load)
    }

    fn apply_load_terminal_report(
        &self,
        commit: &LoadTerminalCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        self.write_at(commit, session::terminal)
    }

    fn apply_native_read_event(
        &self,
        commit: &NativeReadCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        self.write_at(commit, session::native_read)
    }

    fn apply_lifecycle(
        &self,
        event: &LifecycleTransition,
    ) -> Result<LifecycleCommitOutcome, ApplicationError> {
        self.write_at(event, session::lifecycle)
    }

    fn list_eligible_skills(
        &self,
        project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        self.read(|db| catalog::eligible(db, project_root))
    }

    fn list_eligible_skills_with_revision(
        &self,
        project_root: &str,
    ) -> Result<(u64, Vec<IndexedSkillRecord>), ApplicationError> {
        self.read(|db| Ok((catalog::revision(db)?, catalog::eligible(db, project_root)?)))
    }

    fn list_skill_roots(&self) -> Result<Vec<ScopedSkillRoot>, ApplicationError> {
        self.read(catalog::roots)
    }

    fn list_skill_issues(
        &self,
        scope_root_id: Option<&str>,
    ) -> Result<Vec<SkillIssueRecord>, ApplicationError> {
        self.list_skill_issues(scope_root_id)
    }

    fn query_lexical_candidates(
        &self,
        project_root: &str,
        query: &str,
    ) -> Result<Vec<LexicalCandidateHit>, ApplicationError> {
        self.read(|db| catalog::lexical(db, project_root, query))
    }

    fn load_skill_record(
        &self,
        project_root: &str,
        skill_id: &str,
    ) -> Result<Option<IndexedSkillRecord>, ApplicationError> {
        self.read(|db| catalog::record(db, project_root, skill_id))
    }

    fn load_skill_root(
        &self,
        scope_root_id: &str,
    ) -> Result<Option<ScopedSkillRoot>, ApplicationError> {
        self.read(|db| catalog::root(db, scope_root_id))
    }

    fn list_eligible_skills_at_revision(
        &self,
        project_root: &str,
        revision: u64,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        self.read(|db| {
            if catalog::revision(db)? != revision {
                return Err(ApplicationError::SessionBindingConflict(
                    "Catalog revision changed".into(),
                ));
            }
            catalog::eligible(db, project_root)
        })
    }

    fn list_session_skills_at_revision(
        &self,
        session: &SessionRef,
        revision: u64,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        self.read(|db| control::session_skills(db, session, revision))
    }

    fn publish_catalog_atomic(
        &self,
        req: &CatalogPublishRequest,
    ) -> Result<CatalogPublishOutcome, ApplicationError> {
        if self.read(catalog::revision)? != req.expected_revision {
            return Ok(CatalogPublishOutcome::RevisionConflict);
        }
        let search = catalog::prepare(req)?;
        self.write(|db| catalog::publish(db, req, &search, self.now_ms()))
    }

    fn health_check(&self) -> Result<StoreHealth, ApplicationError> {
        self.read(catalog::health)
    }
}
