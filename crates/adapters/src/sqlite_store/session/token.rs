use rusqlite::{Connection, OptionalExtension, params};
use skill_issue_application::ApplicationError;
use skill_issue_domain::session::{ScopeKey, SessionRef, is_valid_session_token};

use super::{pk, sql_error, state};

fn mint_token() -> Result<String, ApplicationError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|err| ApplicationError::IoError(format!("csprng failed: {err}")))?;
    Ok(format!("st_{}", crate::digest::hex(&bytes)))
}

pub(in crate::sqlite_store) fn ensure(
    db: &Connection,
    target: &SessionRef,
    now_ms: i64,
) -> Result<Option<String>, ApplicationError> {
    if target.validate().is_err() {
        return Ok(None);
    }
    let session_pk = pk(&target.key);
    let active: bool = db
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sessions
                WHERE session_pk = ?1 AND context_generation = ?2
                  AND project_key = ?3 AND worktree_path = ?4
            )",
            params![
                session_pk,
                target.generation,
                target.scope.project_root,
                target.scope.worktree_id
            ],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if !active {
        return Ok(None);
    }
    let existing: Option<String> = db
        .query_row(
            "SELECT token FROM session_delivery_tokens
             WHERE session_pk = ?1 AND context_generation = ?2",
            params![session_pk, target.generation],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    if let Some(token) = existing {
        return Ok(Some(token));
    }
    let token = mint_token()?;
    db.execute(
        "INSERT INTO session_delivery_tokens(token, session_pk, context_generation, created_at_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![token, session_pk, target.generation, now_ms.max(0)],
    )
    .map_err(sql_error)?;
    Ok(Some(token))
}

struct TokenSessionRow {
    harness: String,
    host: String,
    project_root: String,
    worktree_id: String,
    generation: u64,
}

fn read_token_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TokenSessionRow> {
    Ok(TokenSessionRow {
        harness: row.get(0)?,
        host: row.get(1)?,
        project_root: row.get(2)?,
        worktree_id: row.get(3)?,
        generation: row.get(4)?,
    })
}

pub(in crate::sqlite_store) fn resolve(
    db: &Connection,
    token: &str,
) -> Result<Option<SessionRef>, ApplicationError> {
    if !is_valid_session_token(token) {
        return Ok(None);
    }
    let row = db
        .query_row(
            "SELECT s.harness_id, s.host_session_id, s.project_key, s.worktree_path, s.context_generation
             FROM session_delivery_tokens t
             JOIN sessions s ON s.session_pk = t.session_pk
             WHERE t.token = ?1 AND s.context_generation = t.context_generation",
            [token],
            read_token_row,
        )
        .optional()
        .map_err(sql_error)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let session = SessionRef {
        key: state::decode_key(&row.harness, &row.host)?,
        scope: ScopeKey::new(row.project_root, row.worktree_id),
        generation: row.generation,
    };
    session
        .validate()
        .map_err(|_| ApplicationError::StoreCorrupt("Invalid persisted session ref".into()))?;
    Ok(Some(session))
}
