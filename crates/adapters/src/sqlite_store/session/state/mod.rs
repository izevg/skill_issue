mod binding;
mod focus;
mod receipts;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use skill_issue_application::ApplicationError;
use skill_issue_domain::session::{
    HarnessNamespace, HostIdentity, ScopeKey, SessionKey, SessionRef, SessionRegistry, SessionState,
};

use super::{catalog, decode, encode, pk, sql_error};
use crate::sqlite_store::rows;

pub(in crate::sqlite_store) use binding::save_bindings;
pub(in crate::sqlite_store) use focus::prune_expired;
pub(super) use focus::{record_touch, save_focus};
pub(in crate::sqlite_store) use receipts::save_native_origins;
pub(super) use receipts::save_receipts;

#[derive(Serialize, Deserialize)]
#[serde(remote = "HarnessNamespace")]
enum Harness {
    Codex,
    Claude,
    Cursor,
    Antigravity,
    Custom(String),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "HostIdentity")]
enum Host {
    Root(String),
    Child(String),
}

#[derive(Serialize, Deserialize)]
struct HarnessId(#[serde(with = "Harness")] HarnessNamespace);

#[derive(Serialize, Deserialize)]
struct HostId(#[serde(with = "Host")] HostIdentity);

#[derive(Serialize, Deserialize)]
#[serde(remote = "SessionKey")]
pub(super) struct KeyData {
    #[serde(with = "Harness")]
    harness: HarnessNamespace,
    #[serde(with = "Host")]
    host: HostIdentity,
}

pub(super) fn decode_key(harness: &str, host: &str) -> Result<SessionKey, ApplicationError> {
    Ok(SessionKey {
        harness: decode::<HarnessId>(harness)?.0,
        host: decode::<HostId>(host)?.0,
    })
}

pub(in crate::sqlite_store) fn registry(
    db: &Connection,
) -> Result<SessionRegistry, ApplicationError> {
    selected_registry(db, None)
}

struct SessionRow {
    id: String,
    harness: String,
    host: String,
    project: String,
    worktree: String,
    generation: u64,
    position: Position,
    parent_harness: Option<String>,
    parent_host: Option<String>,
}

struct Position {
    last_prompt: i64,
    next_seq: u64,
    applied_seq: u64,
    watermark: i64,
    pinned: bool,
    updated_at_ms: i64,
    created_at_ms: i64,
}

impl Position {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            last_prompt: row.get("last_prompt_event_ts_ms")?,
            next_seq: row.get("next_turn_seq")?,
            applied_seq: row.get("last_applied_turn_seq")?,
            watermark: row.get("watermark_ms")?,
            pinned: row.get("is_pinned")?,
            created_at_ms: row.get("created_at_ms")?,
            updated_at_ms: row.get("updated_at_ms")?,
        })
    }
}

impl SessionRow {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            harness: row.get(1)?,
            host: row.get(2)?,
            project: row.get(3)?,
            worktree: row.get(4)?,
            generation: row.get(5)?,
            parent_harness: row.get(12)?,
            parent_host: row.get(13)?,
            position: Position::read(row)?,
        })
    }

    fn hydrate(self, db: &Connection) -> Result<SessionState, ApplicationError> {
        let reference = SessionRef {
            key: decode_key(&self.harness, &self.host)?,
            scope: ScopeKey::new(self.project, self.worktree),
            generation: self.generation,
        };
        let mut state = focus::restore(db, &self.id, &reference)?;
        state.parent_key = self
            .parent_harness
            .zip(self.parent_host)
            .map(|(harness, host)| decode_key(&harness, &host))
            .transpose()?;
        state.created_at_ms = self.position.created_at_ms;
        state.watermark_ms = self.position.watermark;
        state.latest_prompt_ts_ms = self.position.last_prompt;
        state.next_turn_seq = self.position.next_seq;
        state.last_applied_turn_seq = self.position.applied_seq;
        state.pinned = self.position.pinned;
        state.last_activity_ms = self.position.updated_at_ms;
        state.bindings = binding::load(db, &self.id)?;
        Ok(state)
    }
}

pub(super) fn selected_registry(
    db: &Connection,
    id: Option<&str>,
) -> Result<SessionRegistry, ApplicationError> {
    let mut result = SessionRegistry::new(catalog::active_catalog(db)?);
    let listed = rows(
        db,
        "SELECT s.session_pk, s.harness_id, s.host_session_id, s.project_key, s.worktree_path,
        s.context_generation, s.last_prompt_event_ts_ms, s.next_turn_seq, s.last_applied_turn_seq,
        s.watermark_ms, s.is_pinned, s.updated_at_ms, parent.harness_id, parent.host_session_id, s.created_at_ms
        FROM sessions s LEFT JOIN sessions parent ON parent.session_pk = s.parent_session_pk
        WHERE (?1 IS NULL OR s.session_pk = ?1)",
        [id],
        SessionRow::read,
    )?;
    for row in listed {
        let mut state = row.hydrate(db)?;
        receipts::hydrate(db, &mut result, &mut state)?;
        result
            .sessions
            .insert(state.session_ref().key.clone(), state);
    }
    if id.is_none() {
        result.tombstones = tombstones(db)?;
    }
    Ok(result)
}

fn tombstones(db: &Connection) -> Result<std::collections::BTreeSet<SessionKey>, ApplicationError> {
    rows(
        db,
        "SELECT harness_id, host_session_id FROM retired_sessions",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?
    .into_iter()
    .map(|(harness, host)| decode_key(&harness, &host))
    .collect()
}

pub(super) fn save_state(
    db: &Connection,
    state: &SessionState,
    at: i64,
) -> Result<(), ApplicationError> {
    let target = state.session_ref();
    let updated = state.last_activity_ms.max(at);
    db.execute(
        "INSERT INTO sessions (session_pk, harness_id, host_session_id, project_key, worktree_path,
        context_generation, parent_session_pk, is_pinned, next_turn_seq, last_prompt_event_ts_ms,
        last_applied_turn_seq, watermark_ms, created_at_ms, updated_at_ms) VALUES
        (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
        ON CONFLICT(session_pk) DO UPDATE SET context_generation = excluded.context_generation,
        is_pinned = excluded.is_pinned, next_turn_seq = excluded.next_turn_seq,
        last_prompt_event_ts_ms = excluded.last_prompt_event_ts_ms,
        last_applied_turn_seq = excluded.last_applied_turn_seq,
        watermark_ms = excluded.watermark_ms,
        updated_at_ms = MAX(sessions.updated_at_ms, excluded.updated_at_ms)",
        params![
            pk(&target.key),
            encode(&HarnessId(target.key.harness.clone()))?,
            encode(&HostId(target.key.host.clone()))?,
            target.scope.project_root,
            target.scope.worktree_id,
            target.generation,
            state.parent_key.as_ref().map(pk),
            state.pinned,
            state.next_turn_seq,
            state.latest_prompt_ts_ms,
            state.last_applied_turn_seq,
            state.watermark_ms,
            state.created_at_ms,
            updated
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(super) fn retire(db: &Connection, key: &SessionKey) -> Result<(), ApplicationError> {
    db.execute(
        "INSERT OR IGNORE INTO retired_sessions VALUES (?1, ?2)",
        params![
            encode(&HarnessId(key.harness.clone()))?,
            encode(&HostId(key.host.clone()))?
        ],
    )
    .map_err(sql_error)?;
    db.execute("DELETE FROM sessions WHERE session_pk = ?1", [pk(key)])
        .map_err(sql_error)?;
    Ok(())
}
