use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use skill_issue_application::ApplicationError;
use skill_issue_domain::session::{
    EventReceipt, NativeOriginKey, PendingNativeOrigin, SessionKey, SessionRef, SessionRegistry,
    SessionState, TerminalClass, TurnReservation,
};

use super::{KeyData, decode, encode, pk, rows, sql_error};

#[derive(Serialize, Deserialize)]
#[serde(remote = "TerminalClass", rename_all = "snake_case")]
enum Terminal {
    FullSuccess,
    Partial,
    Failed,
    TimedOut,
}

#[derive(Serialize, Deserialize)]
struct TerminalRow(#[serde(with = "Terminal")] TerminalClass);

#[derive(Serialize, Deserialize)]
#[serde(remote = "EventReceipt", rename_all = "snake_case")]
enum Receipt {
    Start {
        source_id: String,
    },
    Fork {
        generation: u64,
        #[serde(with = "KeyData")]
        child: SessionKey,
    },
    Invalidate {
        generation: u64,
        source_id: String,
    },
    Resume {
        generation: u64,
        source_id: String,
    },
    TurnSkipped {
        generation: u64,
        turn_seq: u64,
    },
    TurnScored {
        generation: u64,
        turn_seq: u64,
    },
    RequestLoad {
        generation: u64,
        invocation_id: u64,
    },
    LoadTerminal {
        generation: u64,
        invocation_id: u64,
        #[serde(with = "Terminal")]
        class: TerminalClass,
    },
    NativeRead {
        generation: u64,
        tool_id: String,
    },
    Retire {
        generation: u64,
        source_id: String,
    },
}

#[derive(Serialize, Deserialize)]
struct ReceiptRow(#[serde(with = "Receipt")] EventReceipt);

pub(in crate::sqlite_store::session) fn save_receipts(
    db: &Connection,
    reg: &SessionRegistry,
    key: &SessionKey,
) -> Result<(), ApplicationError> {
    let id = pk(key);
    let mut insert = db
        .prepare(
            "INSERT OR IGNORE INTO processed_events (session_pk, event_id, event_kind, event_ts_ms)
        VALUES (?1, ?2, 'domain', ?3)",
        )
        .map_err(sql_error)?;
    for ((owner, receipt), at) in &reg.receipts {
        if owner == key {
            insert
                .execute(params![id, encode(&ReceiptRow(receipt.clone()))?, at])
                .map_err(sql_error)?;
        }
    }
    Ok(())
}

pub(in crate::sqlite_store) fn save_native_origins(
    db: &Connection,
    reg: &SessionRegistry,
    key: &SessionKey,
) -> Result<(), ApplicationError> {
    let id = pk(key);
    db.execute("DELETE FROM native_origins WHERE session_pk = ?1", [&id])
        .map_err(sql_error)?;
    for (origin, pending) in &reg.pending_native_origins {
        if &origin.session == key {
            let terminal = pending
                .terminal
                .map(|terminal| encode(&TerminalRow(terminal)))
                .transpose()?;
            db.execute(
                "INSERT INTO native_origins VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    origin.generation,
                    origin.tool_id,
                    pending.invocation_id,
                    terminal
                ],
            )
            .map_err(sql_error)?;
        }
    }
    Ok(())
}

pub(super) fn hydrate(
    db: &Connection,
    reg: &mut SessionRegistry,
    state: &mut SessionState,
) -> Result<(), ApplicationError> {
    let id = pk(&state.session_ref().key);
    for (receipt, timestamp) in rows(
        db,
        "SELECT event_id, event_ts_ms FROM processed_events
        WHERE session_pk = ?1 AND event_kind = 'domain'",
        [&id],
        |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
    )? {
        let event = decode::<ReceiptRow>(&receipt)?.0;
        state.restore_generation_floor(&event, timestamp);
        reg.receipts
            .insert((state.session_ref().key.clone(), event), timestamp);
    }
    let target = state.session_ref();
    for (id, value) in reservations(db, &id, target)? {
        reg.reservations
            .insert((target.key.clone(), target.generation, id), value);
    }
    hydrate_native(db, reg, target, &id)
}

fn hydrate_native(
    db: &Connection,
    reg: &mut SessionRegistry,
    target: &SessionRef,
    id: &str,
) -> Result<(), ApplicationError> {
    for (generation, tool_id, invocation_id, terminal) in rows(
        db,
        "SELECT generation, tool_id, invocation_id, terminal FROM native_origins WHERE session_pk = ?1",
        [id],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        },
    )? {
        let terminal = terminal
            .as_deref()
            .map(decode::<TerminalRow>)
            .transpose()?
            .map(|row| row.0);
        reg.pending_native_origins.insert(
            NativeOriginKey {
                session: target.key.clone(),
                generation,
                tool_id,
            },
            PendingNativeOrigin {
                invocation_id,
                terminal,
            },
        );
    }
    Ok(())
}

fn reservations(
    db: &Connection,
    id: &str,
    target: &SessionRef,
) -> Result<Vec<(String, TurnReservation)>, ApplicationError> {
    rows(db, "SELECT prompt_event_id, catalog_revision, event_ts_ms, turn_seq, request_sha256, finalized FROM turn_reservations
        WHERE session_pk = ?1 AND context_generation = ?2", params![id, target.generation], |row| {
        Ok((row.get(0)?, TurnReservation { catalog_revision: row.get(1)?, event_ts_ms: row.get(2)?,
            turn_seq: row.get(3)?, request_digest: row.get(4)?, finalized: row.get(5)? }))
    })
}
