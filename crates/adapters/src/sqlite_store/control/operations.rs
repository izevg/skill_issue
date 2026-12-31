use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use skill_issue_application::ApplicationError;

use super::{
    super::{SqliteStore, decode, encode, feed, sql_error},
    ControlResponse,
};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum OperationKind {
    Reindex {
        full: bool,
    },
    RepairApply {
        scope_root_id: String,
        skill_id: String,
        plan_id: String,
        expect_sha256: String,
        confirm_maintenance: bool,
        #[serde(default)]
        keywords: Option<Vec<String>>,
    },
    RepairRollback {
        scope_root_id: String,
        skill_id: String,
        backup_id: Option<String>,
        confirm_maintenance: bool,
    },
    Doctor {
        probe_scorer: bool,
    },
}

impl OperationKind {
    pub(super) fn route(&self) -> &'static str {
        match self {
            Self::Reindex { .. } => "library/reindex",
            Self::RepairApply { .. } => "library/repair/apply",
            Self::RepairRollback { .. } => "library/repair/rollback",
            Self::Doctor { .. } => "doctor/run",
        }
    }

    pub(super) fn body(&self) -> Value {
        json!(self)
    }
}

pub struct OperationJob {
    pub id: String,
    pub kind: OperationKind,
}

pub(super) fn queue(
    db: &Connection,
    principal: &str,
    id: &str,
    job: &OperationKind,
    now: u64,
) -> Result<ControlResponse, ApplicationError> {
    let response = json!({"operation_id":id,"status":"queued"});
    db.execute(
        "INSERT INTO control_operations
        (operation_id, principal_id, operation, request_json, status, created_at_ms, updated_at_ms)
        VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?5)",
        params![id, principal, job.route(), encode(job)?, now],
    )
    .map_err(sql_error)?;
    feed::event(db, None, "operation_queued", &response, now)?;
    Ok(ControlResponse::ok(202, response, now))
}

impl SqliteStore {
    /// Makes interrupted jobs terminal before serving a new dashboard process.
    pub fn recover_ui_operations(&self, principal: &str) -> Result<(), ApplicationError> {
        self.write(|db| {
            let now = self.now_ms();
            let result = json!({"error":{"code":"OPERATION_INTERRUPTED",
                "message":"Inspect the live target before retrying the interrupted operation"}});
            let ids = super::super::rows(db,
                "UPDATE control_operations SET status = 'needs_confirmation', result_json = ?2, updated_at_ms = ?3
                 WHERE status = 'running' AND principal_id = ?1 RETURNING operation_id",
                params![principal, encode(&result)?, now], |row| row.get::<_, String>(0),
            )?;
            for id in ids {
                feed::event(db, None, "operation_completed",
                    &json!({"operation_id":id,"status":"needs_confirmation"}), now)?;
            }
            Ok(())
        })
    }

    pub fn ui_operation(
        &self,
        principal: &str,
        id: &str,
    ) -> Result<Option<Value>, ApplicationError> {
        self.read(|db| {
            let result = db.query_row(
                "SELECT status, result_json, created_at_ms, updated_at_ms FROM control_operations
                    WHERE operation_id = ?1 AND principal_id = ?2",
                params![id, principal],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, u64>(2)?, row.get::<_, u64>(3)?)),
            ).optional().map_err(sql_error)?;
            result.map(|(status, result, created, updated)| {
                let result: Option<Value> = result.as_deref().map(decode).transpose()?;
                Ok(json!({"operation_id":id,"status":status,"created_at_ms":created,"updated_at_ms":updated,"result":result}))
            }).transpose()
        })
    }

    pub fn claim_ui_operation(
        &self,
        principal: &str,
    ) -> Result<Option<OperationJob>, ApplicationError> {
        self.write(|db| {
            let item = db.query_row(
                "UPDATE control_operations SET status = 'running', updated_at_ms = ?2
                 WHERE operation_id = (SELECT operation_id FROM control_operations
                   WHERE principal_id = ?1 AND status = 'queued' ORDER BY created_at_ms, operation_id LIMIT 1)
                 RETURNING operation_id, request_json",
                params![principal, self.now_ms()], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
            ).optional().map_err(sql_error)?;
            item.map(|(id, kind)| Ok(OperationJob { id, kind: decode(&kind)? })).transpose()
        })
    }

    pub fn finish_ui_operation(
        &self,
        job: &OperationJob,
        response: ControlResponse,
    ) -> Result<(), ApplicationError> {
        self.write(|db| {
            let status = match response.status {
                200..=299 => "succeeded",
                409 | 422 => "needs_confirmation",
                _ => "failed",
            };
            let now = self.now_ms();
            let changed = db.execute(
                "UPDATE control_operations SET status = ?2, result_json = ?3, updated_at_ms = ?4
                    WHERE operation_id = ?1 AND status = 'running'",
                params![job.id, status, encode(&response.body)?, now],
            ).map_err(sql_error)?;
            if changed == 1 {
                feed::event(
                    db,
                    None,
                    "operation_completed",
                    &json!({"operation_id":job.id,"status":status}),
                    now,
                )?;
            }
            Ok(())
        })
    }
}
