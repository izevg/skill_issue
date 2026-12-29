mod operations;
pub(super) mod retention;
mod session_controls;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use skill_issue_application::ApplicationError;

use super::{SqliteStore, decode, encode, sql_error};
use crate::digest::sha256_hex;

pub use operations::{OperationJob, OperationKind};
pub use session_controls::{SessionSkillSettings, SkillToggle};
pub(super) use session_controls::{all_session_settings, session_skills};

const RECEIPT_MS: u64 = 86_400_000;

#[derive(Debug, Clone)]
pub enum ControlAction {
    Toggle(SkillToggle),
    Invalidate {
        session_pk: String,
        expected_generation: u64,
        reason: String,
    },
    Queue {
        operation_id: String,
        job: OperationKind,
    },
}

pub struct ControlRequest<'a> {
    pub principal: &'a str,
    pub key: &'a str,
    pub action: ControlAction,
}

#[derive(Debug, Clone)]
pub struct ControlResponse {
    pub status: u16,
    pub body: Value,
}

impl ControlResponse {
    fn ok(status: u16, mut body: Value, now: u64) -> Self {
        body["schema_version"] = json!("1");
        body["generated_at_ms"] = json!(now);
        Self { status, body }
    }

    fn error(status: u16, code: &str, message: &str, now: u64) -> Self {
        Self::ok(
            status,
            json!({"error":{"code":code,"message":message,"retryable":false,"details":{}}}),
            now,
        )
    }
}

impl ControlAction {
    fn operation(&self) -> Result<String, ApplicationError> {
        let target = match self {
            Self::Toggle(toggle) => (
                toggle.name(),
                vec![&toggle.session_pk, &toggle.root, &toggle.skill],
            ),
            Self::Invalidate { session_pk, .. } => ("invalidate", vec![session_pk]),
            Self::Queue { job, .. } => return Ok(job.route().into()),
        };
        encode(&target)
    }

    fn body(&self) -> Value {
        match self {
            Self::Toggle(toggle) => toggle.body(),
            Self::Invalidate {
                expected_generation,
                reason,
                ..
            } => {
                json!({"expected_generation":expected_generation,"reason":reason})
            }
            Self::Queue { job, .. } => job.body(),
        }
    }
}

impl SqliteStore {
    /// Atomically applies a UI action or returns its committed idempotency receipt.
    pub fn apply_ui_control(
        &self,
        req: &ControlRequest<'_>,
    ) -> Result<ControlResponse, ApplicationError> {
        let operation = req.action.operation()?;
        let mut body = req.action.body();
        body.sort_all_objects();
        let digest = sha256_hex(encode(&body)?.as_bytes());
        self.write(|db| apply(db, req, &operation, &digest, self.now_ms()))
    }
}

fn apply(
    db: &Connection,
    req: &ControlRequest<'_>,
    operation: &str,
    digest: &str,
    now: u64,
) -> Result<ControlResponse, ApplicationError> {
    db.execute(
        "DELETE FROM idempotency_receipts WHERE expires_at_ms <= ?1",
        [now],
    )
    .map_err(sql_error)?;
    if let Some(previous) = prior(db, req, operation, digest, now)? {
        return Ok(previous);
    }
    let response = match &req.action {
        ControlAction::Toggle(toggle) => session_controls::toggle(db, toggle, now)?,
        ControlAction::Invalidate {
            session_pk,
            expected_generation,
            ..
        } => session_controls::invalidate(db, session_pk, *expected_generation, req.key, now)?,
        ControlAction::Queue { operation_id, job } => {
            operations::queue(db, req.principal, operation_id, job, now)?
        }
    };
    db.execute(
        "INSERT INTO idempotency_receipts VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            req.principal,
            operation,
            req.key,
            digest,
            response.status,
            encode(&response.body)?,
            now,
            now.saturating_add(RECEIPT_MS)
        ],
    )
    .map_err(sql_error)?;
    Ok(response)
}

fn prior(
    db: &Connection,
    req: &ControlRequest<'_>,
    operation: &str,
    digest: &str,
    now: u64,
) -> Result<Option<ControlResponse>, ApplicationError> {
    let found = db
        .query_row(
            "SELECT request_sha256, http_status, response_json FROM idempotency_receipts
            WHERE principal_id = ?1 AND operation = ?2 AND idempotency_key = ?3",
            params![req.principal, operation, req.key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(sql_error)?;
    found
        .map(|(stored, status, body)| {
            if stored == digest {
                return Ok(ControlResponse {
                    status,
                    body: decode(&body)?,
                });
            }
            Ok(ControlResponse::error(
                409,
                "IDEMPOTENCY_KEY_REUSED",
                "Idempotency key was already used for a different request",
                now,
            ))
        })
        .transpose()
}
