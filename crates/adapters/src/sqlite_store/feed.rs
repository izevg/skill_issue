use std::collections::BTreeMap;

mod summary;
pub(super) mod telemetry;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use skill_issue_application::{
    ApplicationError,
    ports::{IndexedSkillRecord, SkillIssueRecord, StoreHealth},
};
use skill_issue_domain::session::{SessionRef, SessionState};

use super::{
    SqliteStore, catalog,
    control::{SessionSkillSettings, all_session_settings, retention},
    decode, encode, rows, session, sql_error,
};
pub use summary::UiSessionSummary;
pub use telemetry::LatencyPercentiles;
use telemetry::metrics;

/// Durable redacted state change available for SSE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateEvent {
    pub event_seq: u64,
    pub session_pk: Option<String>,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSnapshot {
    pub snapshot_event_seq: u64,
    pub pruned_through: u64,
    pub catalog_revision: u64,
    pub sessions: Vec<SessionState>,
    pub session_summaries: BTreeMap<String, UiSessionSummary>,
    pub skill_settings: BTreeMap<String, SessionSkillSettings>,
    pub skill_metadata: BTreeMap<String, UiSkillMetadata>,
}

pub type UiSkillMetadata = BTreeMap<(String, String), UiBindingMetadata>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiBindingMetadata {
    pub last_reason: Option<String>,
    pub updated_at_ms: i64,
}

/// A dashboard projection read at one durable event watermark.
pub struct UiDashboard {
    pub snapshot: UiSnapshot,
    pub health: StoreHealth,
    pub records: Vec<IndexedSkillRecord>,
    pub metrics: Value,
    pub scorer_latency: LatencyPercentiles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedReplay {
    Resync,
    Events(Vec<StateEvent>),
}

fn bounds(db: &Connection) -> Result<(u64, u64), ApplicationError> {
    db.query_row(
        "SELECT pruned_through, (SELECT COALESCE(MAX(event_seq), 0) FROM state_events)
        FROM state_event_bounds WHERE singleton = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .map_err(sql_error)
}

pub(super) fn event(
    db: &Connection,
    session: Option<&str>,
    kind: &str,
    payload: &serde_json::Value,
    at: u64,
) -> Result<(), ApplicationError> {
    db.execute("INSERT INTO state_events (session_pk, event_type, payload_json, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
        params![session, kind, encode(payload)?, at]).map_err(sql_error)?;
    Ok(())
}

impl SqliteStore {
    /// Returns aggregates without extrapolating unavailable token and latency observations.
    pub fn ui_metrics(&self, hours: u64) -> Result<Value, ApplicationError> {
        let cutoff = self
            .now_ms()
            .saturating_sub(hours.saturating_mul(3_600_000));
        self.read(|db| metrics(db, cutoff, hours))
    }

    pub fn read_ui_snapshot(&self) -> Result<UiSnapshot, ApplicationError> {
        self.read(|db| snapshot(db, self.now_i64()))
    }

    pub fn read_ui_dashboard(
        &self,
        project: &str,
        session_pk: Option<&str>,
    ) -> Result<UiDashboard, ApplicationError> {
        let cutoff = self.now_ms().saturating_sub(86_400_000);
        self.read(|db| {
            let mut snapshot = snapshot(db, self.now_i64())?;
            if let Some(key) = session_pk {
                snapshot
                    .sessions
                    .retain(|state| session::pk(&state.session_ref().key) == key);
                snapshot.skill_settings.retain(|pk, _| pk == key);
                snapshot.skill_metadata.retain(|pk, _| pk == key);
                snapshot.session_summaries.retain(|pk, _| pk == key);
            }
            let project = session_pk
                .and_then(|_| snapshot.sessions.first())
                .map_or(project, |state| &state.session_ref().scope.project_root);
            Ok(UiDashboard {
                health: catalog::health(db)?,
                records: catalog::eligible(db, project)?,
                metrics: metrics(db, cutoff, 24)?,
                scorer_latency: telemetry::scorer_latency(db, cutoff)?,
                snapshot,
            })
        })
    }

    pub fn replay_state_events(&self, cursor: Option<u64>) -> Result<FeedReplay, ApplicationError> {
        self.read(|db| {
            let (pruned, latest) = bounds(db)?;
            let Some(cursor) = cursor.filter(|cursor| (pruned..=latest).contains(cursor)) else {
                return Ok(FeedReplay::Resync);
            };
            replay(db, cursor).map(FeedReplay::Events)
        })
    }

    pub fn prune_state_events(&self, now_ms: u64) -> Result<usize, ApplicationError> {
        self.write(|db| {
            let cutoff = now_ms.saturating_sub(86_400_000);
            let retain: Option<u64> = db
                .query_row(
                    "SELECT event_seq FROM state_events
                ORDER BY event_seq DESC LIMIT 1 OFFSET 9999",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_error)?;
            let Some(retain) = retain else { return Ok(0) };
            prune_prefix(db, cutoff, retain)
        })
    }

    pub fn list_skill_issues(
        &self,
        scope_root_id: Option<&str>,
    ) -> Result<Vec<SkillIssueRecord>, ApplicationError> {
        self.read(|db| catalog::issues(db, scope_root_id))
    }

    pub fn list_catalog_records_with_issues(
        &self,
        project: &str,
    ) -> Result<Vec<IndexedSkillRecord>, ApplicationError> {
        self.read(|db| catalog::records_with_issues(db, project))
    }

    pub fn list_sessions(&self) -> Result<Vec<SessionRef>, ApplicationError> {
        self.read(|db| {
            Ok(session::registry(db)?
                .sessions
                .values()
                .map(|state| state.session_ref().clone())
                .collect())
        })
    }

    pub fn prune_sessions(&self) -> Result<usize, ApplicationError> {
        self.write(|db| retention::prune(db, self.now_i64()))
    }

    pub fn prune_sessions_older_than(
        &self,
        older_than_days: u32,
    ) -> Result<usize, ApplicationError> {
        if older_than_days == 0 {
            return Err(ApplicationError::InvalidArgs(
                "Retention must be at least one day".into(),
            ));
        }
        self.write(|db| retention::prune_explicit(db, self.now_i64(), older_than_days))
    }
}

fn snapshot(db: &Connection, now_ms: i64) -> Result<UiSnapshot, ApplicationError> {
    let (pruned_through, snapshot_event_seq) = bounds(db)?;
    let registry = session::registry(db)?;
    Ok(UiSnapshot {
        snapshot_event_seq,
        pruned_through,
        catalog_revision: registry.catalog.revision,
        sessions: registry.sessions.into_values().collect(),
        session_summaries: summary::sessions(db, now_ms)?,
        skill_settings: all_session_settings(db)?,
        skill_metadata: binding_metadata(db)?,
    })
}

fn binding_metadata(
    db: &Connection,
) -> Result<BTreeMap<String, UiSkillMetadata>, ApplicationError> {
    let bindings = rows(
        db,
        "SELECT session_pk, scope_root_id, skill_id, last_reason, updated_at_ms FROM session_skill_states",
        [],
        |row| {
            Ok((
                row.get(0)?,
                (row.get(1)?, row.get(2)?),
                UiBindingMetadata {
                    last_reason: row.get(3)?,
                    updated_at_ms: row.get(4)?,
                },
            ))
        },
    )?;
    let mut metadata = BTreeMap::<_, UiSkillMetadata>::new();
    for (pk, key, binding) in bindings {
        metadata.entry(pk).or_default().insert(key, binding);
    }
    Ok(metadata)
}

fn replay(db: &Connection, cursor: u64) -> Result<Vec<StateEvent>, ApplicationError> {
    rows(
        db,
        "SELECT event_seq, session_pk, event_type, payload_json, created_at_ms
        FROM state_events WHERE event_seq > ?1 ORDER BY event_seq",
        [cursor],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get::<_, String>(3)?,
                row.get(4)?,
            ))
        },
    )?
    .into_iter()
    .map(
        |(event_seq, session_pk, event_type, payload, created_at_ms)| {
            decode(&payload).map(|payload| StateEvent {
                event_seq,
                session_pk,
                event_type,
                payload,
                created_at_ms,
            })
        },
    )
    .collect()
}

fn prune_prefix(db: &Connection, cutoff: u64, retain: u64) -> Result<usize, ApplicationError> {
    let last: Option<u64> = db
        .query_row(
            "SELECT MAX(event_seq) FROM state_events
        WHERE event_seq < COALESCE((SELECT MIN(event_seq) FROM state_events
        WHERE created_at_ms >= ?1 OR event_seq >= ?2), ?2)",
            params![cutoff, retain],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    let Some(last) = last else { return Ok(0) };
    let count = db
        .execute("DELETE FROM state_events WHERE event_seq <= ?1", [last])
        .map_err(sql_error)?;
    db.execute(
        "UPDATE state_event_bounds SET pruned_through = ?1 WHERE singleton = 1",
        [last],
    )
    .map_err(sql_error)?;
    Ok(count)
}
