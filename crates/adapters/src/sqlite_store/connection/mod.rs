//! SQLite connection setup, WAL configuration, and revision-fenced transaction helpers.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rusqlite::{Connection, TransactionBehavior};
use skill_issue_application::{
    ApplicationError,
    ports::{ClockPort, storage::StoreResult},
};

use super::{SqliteStore, catalog, migrate, session, sql_error};
use crate::clock::SystemClock;

#[cfg(test)]
mod tests;

impl SqliteStore {
    pub(in crate::sqlite_store) fn without_busy_wait(&self) -> Self {
        Self {
            busy_timeout: Duration::ZERO,
            ..self.clone()
        }
    }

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

    pub(in crate::sqlite_store) fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    pub(in crate::sqlite_store) fn now_i64(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    pub(in crate::sqlite_store) fn connect(&self) -> Result<Connection, ApplicationError> {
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

    pub(in crate::sqlite_store) fn write<T>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T, ApplicationError>,
    ) -> Result<T, ApplicationError> {
        self.transaction(TransactionBehavior::Immediate, op)
    }

    pub(in crate::sqlite_store) fn read<T>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T, ApplicationError>,
    ) -> Result<T, ApplicationError> {
        self.transaction(TransactionBehavior::Deferred, op)
    }

    pub(in crate::sqlite_store) fn read_at_revision<T>(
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

    pub(in crate::sqlite_store) fn write_at<A, R>(
        &self,
        arg: &A,
        op: fn(&Connection, &A, i64) -> Result<R, ApplicationError>,
    ) -> Result<R, ApplicationError> {
        self.write(|db| op(db, arg, self.now_i64()))
    }
}
