use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use skill_issue_application::ApplicationError;
use skill_issue_domain::{
    governor::{
        TouchFocus, TouchSet,
        touch_set::{consume_snapshot, observe_touch},
    },
    session::{
        FocusSnapshot, ScoredTurn, SessionRef, SessionRegistry, SessionState, TransitionOutcome,
    },
};

use super::{decode, encode, rows, sql_error};

#[derive(Deserialize, Serialize)]
enum FocusEvent {
    Touch {
        strong: u64,
        weak: u64,
        at: u64,
    },
    Consume {
        snapshot_seq: u64,
        at: i64,
        reset: bool,
    },
}

struct Replay {
    registry: SessionRegistry,
    snapshots: Vec<Snapshot>,
    projection: TouchFocus,
}

struct Snapshot {
    seq: u64,
    token: FocusSnapshot,
    revision: u64,
    expires_ms: u64,
}

fn replay(db: &Connection, id: &str, target: &SessionRef) -> Result<Replay, ApplicationError> {
    let mut registry = SessionRegistry::default();
    registry
        .sessions
        .insert(target.key.clone(), SessionState::new(target.clone())?);
    let mut replay = Replay {
        registry,
        snapshots: Vec::new(),
        projection: TouchFocus::default(),
    };
    for (seq, value) in rows(
        db,
        "SELECT touch_seq, event_json FROM touch_history
        WHERE session_pk = ?1 ORDER BY touch_seq",
        [id],
        |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
    )? {
        replay.apply(target, seq, decode(&value)?)?;
        if let Some(token) = replay.registry.snapshot_focus(target, 0) {
            let focus = replay.projection;
            replay.snapshots.push(Snapshot {
                seq,
                token,
                revision: focus.revision,
                expires_ms: focus.expires_ms,
            });
        }
    }
    Ok(replay)
}

impl Replay {
    fn apply(
        &mut self,
        target: &SessionRef,
        seq: u64,
        event: FocusEvent,
    ) -> Result<(), ApplicationError> {
        match event {
            FocusEvent::Touch { strong, weak, at } => {
                let touch = TouchSet { strong, weak };
                self.registry.record_touch(target, touch, at);
                self.projection = observe_touch(self.projection, touch, at);
                Ok(())
            }
            FocusEvent::Consume {
                snapshot_seq,
                at,
                reset,
            } => self.consume(target, seq, snapshot_seq, at, reset),
        }
    }

    fn consume(
        &mut self,
        target: &SessionRef,
        seq: u64,
        snapshot_seq: u64,
        at: i64,
        reset: bool,
    ) -> Result<(), ApplicationError> {
        let invalid = || ApplicationError::StoreCorrupt("Invalid workspace focus history".into());
        let focus = self
            .snapshots
            .iter()
            .find(|snapshot| snapshot.seq == snapshot_seq)
            .ok_or_else(invalid)?;
        let key = format!("focus:{seq}");
        let turn_seq = self
            .registry
            .reserve_turn(target, &key, &key, at)
            .ok_or_else(invalid)?;
        let turn = ScoredTurn {
            catalog_revision: 0,
            observations: &[],
            final_list: &[],
            focus: Some(&focus.token),
            reset_covered: reset,
            required_exit_bps: 0,
        };
        if self
            .registry
            .apply_turn_scored(target, &key, turn_seq, turn, at)
            != TransitionOutcome::Applied
        {
            return Err(invalid());
        }
        self.projection = consume_snapshot(
            self.projection,
            focus.token.strong(),
            focus.revision,
            focus.expires_ms,
            u64::try_from(at).map_err(|_| invalid())?,
            reset,
        );
        Ok(())
    }
}

pub(super) fn restore(
    db: &Connection,
    id: &str,
    target: &SessionRef,
) -> Result<SessionState, ApplicationError> {
    replay(db, id, target)?
        .registry
        .sessions
        .remove(&target.key)
        .ok_or_else(|| ApplicationError::StoreCorrupt("Missing workspace focus owner".into()))
}

pub(in crate::sqlite_store::session) fn touch_projection(
    db: &Connection,
    id: &str,
) -> Result<TouchFocus, ApplicationError> {
    db.query_row("SELECT touch_strong_mask, touch_weak_mask, touch_covered_mask, touch_revision, touch_expires_ms
        FROM sessions WHERE session_pk = ?1", [id], |row| {
        Ok(TouchFocus { pending: TouchSet { strong: row.get::<_, i64>(0)? as u64, weak: row.get::<_, i64>(1)? as u64 },
            covered: row.get::<_, i64>(2)? as u64, revision: row.get(3)?, expires_ms: row.get(4)? })
    }).map_err(sql_error)
}

pub(in crate::sqlite_store::session) fn record_touch(
    db: &Connection,
    id: &str,
    touch: TouchSet,
    at: u64,
) -> Result<(), ApplicationError> {
    let previous = touch_projection(db, id)?;
    let next = observe_touch(previous, touch, at);
    if next.expires_ms != previous.expires_ms {
        db.execute("DELETE FROM touch_history WHERE session_pk = ?1", [id])
            .map_err(sql_error)?;
    }
    if next != previous {
        append(
            db,
            id,
            next,
            FocusEvent::Touch {
                strong: touch.strong,
                weak: touch.weak,
                at,
            },
        )?;
    }
    db.execute(
        "UPDATE sessions SET updated_at_ms = MAX(updated_at_ms, ?2) WHERE session_pk = ?1",
        params![id, at],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(in crate::sqlite_store::session) fn prune_expired(
    db: &Connection,
    now: i64,
) -> Result<(), ApplicationError> {
    db.execute(
        "DELETE FROM touch_history WHERE session_pk IN (
        SELECT session_pk FROM sessions WHERE touch_expires_ms > 0 AND touch_expires_ms <= ?1
    )",
        [now],
    )
    .map_err(sql_error)?;
    db.execute("UPDATE sessions SET touch_revision = touch_revision + (touch_strong_mask != 0 OR touch_weak_mask != 0),
        touch_strong_mask = 0, touch_weak_mask = 0, touch_expires_ms = 0
        WHERE touch_expires_ms > 0 AND touch_expires_ms <= ?1", [now]).map_err(sql_error)?;
    Ok(())
}

pub(in crate::sqlite_store::session) fn consume_focus(
    db: &Connection,
    id: &str,
    target: &SessionRef,
    token: &FocusSnapshot,
    at: i64,
    reset: bool,
) -> Result<(), ApplicationError> {
    let replay = replay(db, id, target)?;
    let Some(snapshot) = replay
        .snapshots
        .iter()
        .rev()
        .find(|snapshot| snapshot.token == *token)
    else {
        return Ok(());
    };
    let now = u64::try_from(at).map_err(|_| {
        ApplicationError::InvalidArgs("Focus consumption timestamp must be nonnegative".into())
    })?;
    // A compacted journal supplies opaque tokens for its own window. The
    // stored projection retains covered bits and the durable revision.
    let previous = touch_projection(db, id)?;
    let next = consume_snapshot(
        previous,
        token.strong(),
        previous.revision,
        snapshot.expires_ms,
        now,
        reset,
    );
    if next == previous {
        return Ok(());
    }
    append(
        db,
        id,
        next,
        FocusEvent::Consume {
            snapshot_seq: snapshot.seq,
            at,
            reset,
        },
    )
}

fn append(
    db: &Connection,
    id: &str,
    focus: TouchFocus,
    event: FocusEvent,
) -> Result<(), ApplicationError> {
    db.execute(
        "INSERT INTO touch_history (session_pk, event_json) VALUES (?1, ?2)",
        params![id, encode(&event)?],
    )
    .map_err(sql_error)?;
    db.execute(
        "UPDATE sessions SET touch_strong_mask = ?2, touch_weak_mask = ?3, touch_covered_mask = ?4,
        touch_revision = ?5, touch_expires_ms = ?6 WHERE session_pk = ?1",
        params![
            id,
            focus.pending.strong as i64,
            focus.pending.weak as i64,
            focus.covered as i64,
            focus.revision,
            focus.expires_ms
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}
