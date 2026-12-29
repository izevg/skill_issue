use rusqlite::{Connection, OptionalExtension, params};
use skill_issue_application::{ApplicationError, ports::PostDebitRequest};
use skill_issue_domain::governor::{OperationScope, decision::ledger::MINUTE_WINDOW_MS};

use super::{Scope, encode, fence_value, sql_error};
use crate::{digest::sha256_hex, sqlite_store::session};

enum Aggregate {
    Session(String, u64),
    Eval(String, u64),
}

pub(super) struct Debit {
    op: String,
    kind: &'static str,
    turn: Option<(String, u64, u64)>,
    aggregate: Option<Aggregate>,
    prior_posts: u64,
}

fn op_id(value: &impl serde::Serialize) -> Result<String, ApplicationError> {
    Ok(sha256_hex(encode(value)?.as_bytes()))
}

impl Debit {
    pub(super) fn resolve(
        db: &Connection,
        scope: &OperationScope,
        endpoint: &str,
    ) -> Result<Option<Self>, ApplicationError> {
        match scope {
            OperationScope::PromptTurn {
                session_id,
                turn_seq,
            } => Self::bound(db, session_id, Some(*turn_seq), scope, endpoint),
            OperationScope::BoundSearch {
                session_id,
                turn_seq,
                ..
            } => Self::bound(db, session_id, *turn_seq, scope, endpoint),
            OperationScope::OnlineEval { run_id, .. } => {
                let id = op_id(&("eval", run_id))?;
                let total = db.query_row("SELECT COALESCE(SUM(posts_sent), 0) FROM operation_usage WHERE aggregate_id = ?1",
                    [&id], |row| row.get(0)).map_err(sql_error)?;
                Self::operation(
                    db,
                    scope,
                    endpoint,
                    "online_eval",
                    Some(Aggregate::Eval(id, total)),
                )
            }
            OperationScope::UnboundSearch { .. } => {
                Self::operation(db, scope, endpoint, "unbound_search", None)
            }
            OperationScope::DoctorProbe { .. } => {
                Self::operation(db, scope, endpoint, "doctor_probe", None)
            }
        }
    }

    fn bound(
        db: &Connection,
        session_id: &str,
        seq: Option<u64>,
        scope: &OperationScope,
        endpoint: &str,
    ) -> Result<Option<Self>, ApplicationError> {
        let pk = session::opaque_pk(session_id);
        let live = db
            .query_row(
                "SELECT context_generation, posts_sent FROM sessions WHERE session_pk = ?1",
                [&pk],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)),
            )
            .optional()
            .map_err(sql_error)?;
        let Some((generation, sent)) = live else {
            return Ok(None);
        };
        let aggregate = Some(Aggregate::Session(pk.clone(), sent));
        let Some(seq) = seq else {
            return Self::operation(db, scope, endpoint, "bound_search", aggregate);
        };
        let turn = db
            .query_row(
                "SELECT turn_posts_sent FROM turn_reservations
                 WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3
                 AND (NOT ?4 OR (finalized = 0 AND scorer_owner IS NOT NULL))",
                params![
                    pk,
                    generation,
                    seq,
                    matches!(scope, OperationScope::PromptTurn { .. })
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        let Some(sent) = turn else {
            return Ok(None);
        };
        Ok(Some(Self {
            op: op_id(&("turn", &pk, generation, seq))?,
            kind: "turn",
            turn: Some((pk, generation, seq)),
            aggregate,
            prior_posts: sent,
        }))
    }

    fn operation(
        db: &Connection,
        scope: &OperationScope,
        endpoint: &str,
        kind: &'static str,
        aggregate: Option<Aggregate>,
    ) -> Result<Option<Self>, ApplicationError> {
        let op = op_id(&Scope(scope.clone()))?;
        let previous = db
            .query_row(
                "SELECT endpoint_key, posts_sent FROM operation_usage WHERE operation_id = ?1",
                [&op],
                |row| Ok((row.get::<_, String>(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?;
        let prior_posts = match previous {
            Some((key, _)) if key != endpoint => return Ok(None),
            Some((_, count)) => count,
            None => 0,
        };
        Ok(Some(Self {
            op,
            kind,
            turn: None,
            aggregate,
            prior_posts,
        }))
    }

    pub(super) fn has_capacity(
        &self,
        db: &Connection,
        req: &PostDebitRequest,
    ) -> Result<bool, ApplicationError> {
        let now = req.grant.now_ms;
        let cutoff = i64::try_from(now)
            .map_err(|_| ApplicationError::InvalidArgs("POST timestamp out of range".into()))?
            - i64::try_from(MINUTE_WINDOW_MS)
                .map_err(|_| ApplicationError::StoreCorrupt("Invalid minute window".into()))?;
        let minute: u64 = db
            .query_row(
                "SELECT COUNT(*) FROM endpoint_debits WHERE endpoint_key = ?1
            AND charged_ms > ?2 AND charged_ms <= ?3",
                params![req.endpoint_key, cutoff, now],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        let Some(offset) = req.required_posts.checked_sub(1) else {
            return Ok(false);
        };
        let cfg = req.grant.config;
        let op_usage = self.prior_posts.saturating_add(offset);
        let op_ok = if self.kind == "doctor_probe" {
            op_usage == 0
        } else {
            cfg.max_posts_per_turn.allows(op_usage)
        };
        let session_ok = self.aggregate.as_ref().is_none_or(|bucket| {
            let (Aggregate::Session(_, used) | Aggregate::Eval(_, used)) = bucket;
            cfg.max_posts_per_session
                .allows(used.saturating_add(offset))
        });
        Ok(op_ok
            && session_ok
            && cfg
                .max_posts_per_minute
                .allows(minute.saturating_add(offset)))
    }

    pub(super) fn consume(
        &self,
        db: &Connection,
        req: &PostDebitRequest,
        id: u64,
    ) -> Result<(), ApplicationError> {
        let now = req.grant.now_ms;
        let next = id.checked_add(1).ok_or_else(|| {
            ApplicationError::StoreUnavailable("POST permit IDs exhausted".into())
        })?;
        self.charge_operation(db, &req.endpoint_key, now)?;
        if let Some(Aggregate::Session(pk, _)) = &self.aggregate {
            db.execute(
                "UPDATE sessions SET posts_sent = posts_sent + 1 WHERE session_pk = ?1",
                [pk],
            )
            .map_err(sql_error)?;
        }
        db.execute("INSERT INTO endpoint_debits (endpoint_key, charged_ms, operation_id, ordinal, permit_id, scope_json, fence_json)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![req.endpoint_key, now, self.op, self.prior_posts, id,
            encode(&Scope(req.grant.scope.clone()))?, fence_value(&req.fence)?]).map_err(sql_error)?;
        db.execute(
            "UPDATE permit_clock SET next_id = ?1, last_clock_ms = ?2 WHERE singleton = 1",
            params![next, now],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    fn charge_operation(
        &self,
        db: &Connection,
        endpoint: &str,
        now: u64,
    ) -> Result<(), ApplicationError> {
        if let Some((pk, generation, seq)) = &self.turn {
            db.execute(
                "UPDATE turn_reservations SET turn_posts_sent = turn_posts_sent + 1
                WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3",
                params![pk, generation, seq],
            )
            .map_err(sql_error)?;
        } else {
            let eval_run = match &self.aggregate {
                Some(Aggregate::Eval(id, _)) => Some(id),
                _ => None,
            };
            db.execute("INSERT INTO operation_usage (operation_id, operation_kind, endpoint_key, posts_sent, created_at_ms, updated_at_ms, aggregate_id)
                VALUES (?1, ?2, ?3, 1, ?4, ?4, ?5)
                ON CONFLICT(operation_id) DO UPDATE SET posts_sent = posts_sent + 1, updated_at_ms = excluded.updated_at_ms",
                params![self.op, self.kind, endpoint, now, eval_run]).map_err(sql_error)?;
        }
        Ok(())
    }
}
