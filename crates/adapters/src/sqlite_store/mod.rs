//! Durable SQLite state adapter.

mod admission;
mod catalog;
mod feed;
mod session;

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, TransactionBehavior};
use serde::{Serialize, de::DeserializeOwned};
use skill_issue_application::{ApplicationError, ports::*};
use skill_issue_domain::{
    breaker::BreakerState,
    governor::TouchSet,
    session::{SessionRef, SessionRegistry, TransitionOutcome},
};

pub use feed::{FeedReplay, StateEvent, UiSnapshot};

/// Durable SQLite state. Each operation uses its own configured connection.
#[derive(Debug, Clone)]
pub struct SqliteStore {
    path: PathBuf,
    busy_timeout: Duration,
}

impl SqliteStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ApplicationError> {
        Self::open_with_timeout(path, Duration::from_millis(2_000))
    }

    pub fn open_with_timeout(
        path: impl Into<PathBuf>,
        busy_timeout: Duration,
    ) -> Result<Self, ApplicationError> {
        let path = path.into();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|error| ApplicationError::StoreUnavailable(error.to_string()))?;
        }
        let store = Self { path, busy_timeout };
        store.write(migrate)?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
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

fn migrate(db: &Connection) -> Result<(), ApplicationError> {
    let version = db
        .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
        .map_err(sql_error)?;
    match version {
        0 => db
            .execute_batch(include_str!("schema.sql"))
            .map_err(sql_error)
            .and_then(|()| migrate_v2(db)),
        1 => migrate_v2(db),
        2 => Ok(()),
        _ => Err(ApplicationError::StoreUnavailable(format!(
            "Unsupported SQLite schema version {version}"
        ))),
    }
}

fn migrate_v2(db: &Connection) -> Result<(), ApplicationError> {
    db.execute_batch(
        "ALTER TABLE sessions ADD COLUMN last_admitted_batch_json TEXT;
         UPDATE skills SET file_sha256 = 'sha256:' || file_sha256 WHERE length(file_sha256) = 64;
         UPDATE session_skill_states SET pending_file_sha256 = 'sha256:' || pending_file_sha256
          WHERE length(pending_file_sha256) = 64;
         CREATE INDEX idx_touch_history_session ON touch_history(session_pk, touch_seq);
         PRAGMA user_version = 2;",
    )
    .map_err(sql_error)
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

impl StateStorePort for SqliteStore {
    fn admit_and_consume_post_permit(
        &self,
        req: &PostDebitRequest,
    ) -> Result<PermitAdmission, ApplicationError> {
        self.write(|db| admission::admit(db, req))
    }

    fn load_breaker(&self, endpoint_key: &str) -> Result<BreakerState, ApplicationError> {
        self.read(|db| admission::breaker(db, endpoint_key))
    }

    fn claim_breaker_probe(
        &self,
        req: &ClaimProbeRequest,
    ) -> Result<Option<ClaimedProbe>, ApplicationError> {
        self.write(|db| admission::claim(db, req))
    }

    fn finalize_breaker_outcome(
        &self,
        req: &BreakerFinalizeRequest,
    ) -> Result<FenceResult<BreakerState>, ApplicationError> {
        self.write(|db| admission::complete(db, req))
    }

    fn load_registry(&self) -> Result<SessionRegistry, ApplicationError> {
        self.read(session::registry)
    }

    fn load_session_snapshot(
        &self,
        target: &SessionRef,
        now_ms: u64,
    ) -> Result<Option<SessionSnapshot>, ApplicationError> {
        self.read(|db| session::snapshot(db, target, now_ms))
    }

    fn reserve_and_claim_prompt(
        &self,
        req: &ReservePromptRequest,
    ) -> Result<PromptReservationOutcome, ApplicationError> {
        self.write(|db| session::reserve(db, req))
    }

    fn finish_prompt(&self, commit: &SkippedTurnCommit) -> Result<(), ApplicationError> {
        self.write(|db| session::finish(db, commit))
    }

    fn commit_scored_turn(
        &self,
        commit: &ScoredTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        self.write(|db| session::score(db, commit))
    }

    fn commit_skipped_turn(
        &self,
        commit: &SkippedTurnCommit,
    ) -> Result<FenceResult<()>, ApplicationError> {
        self.write(|db| session::skip(db, commit))
    }

    fn record_workspace_touch(
        &self,
        target: &SessionRef,
        tool_id: &str,
        touch: TouchSet,
        event_ms: u64,
    ) -> Result<bool, ApplicationError> {
        self.write(|db| session::touch(db, target, tool_id, touch, event_ms))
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
        self.write(|db| session::stage_load(db, commit))
    }

    fn apply_load_terminal_report(
        &self,
        commit: &LoadTerminalCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        self.write(|db| session::terminal(db, commit))
    }

    fn apply_native_read_event(
        &self,
        commit: &NativeReadCommit,
    ) -> Result<TransitionOutcome, ApplicationError> {
        self.write(|db| session::native_read(db, commit))
    }

    fn apply_lifecycle(
        &self,
        event: &LifecycleTransition,
    ) -> Result<LifecycleCommitOutcome, ApplicationError> {
        self.write(|db| session::lifecycle(db, event))
    }

    fn list_eligible_skills(
        &self,
        project_root: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        self.read(|db| catalog::eligible(db, project_root))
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

    fn publish_catalog_atomic(
        &self,
        req: &CatalogPublishRequest,
    ) -> Result<CatalogPublishOutcome, ApplicationError> {
        if self.read(catalog::revision)? != req.expected_revision {
            return Ok(CatalogPublishOutcome::RevisionConflict);
        }
        let search = catalog::prepare(req)?;
        self.write(|db| catalog::publish(db, req, &search))
    }

    fn health_check(&self) -> Result<StoreHealth, ApplicationError> {
        self.read(catalog::health)
    }
}
