mod circuit;
mod usage;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use skill_issue_application::{
    ApplicationError,
    ports::{BreakerFence, ClockPort, PermitAdmission, PostDebitRequest},
};
use skill_issue_domain::{
    breaker::{BreakerMode, BreakerState, TripOrigin},
    governor::{CommittedPermit, OperationScope, SkipReason},
};

use super::{encode, session, sql_error};

pub(super) use circuit::{breaker, claim, complete};

#[derive(Serialize, Deserialize)]
#[serde(remote = "OperationScope", rename_all = "snake_case")]
enum ScopeData {
    PromptTurn {
        session_id: String,
        turn_seq: u64,
    },
    BoundSearch {
        session_id: String,
        operation_id: String,
        turn_seq: Option<u64>,
    },
    UnboundSearch {
        operation_id: String,
    },
    DoctorProbe {
        operation_id: String,
    },
    OnlineEval {
        run_id: String,
        case_id: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Scope(#[serde(with = "ScopeData")] OperationScope);

fn fence_value(fence: &BreakerFence) -> Result<String, ApplicationError> {
    encode(&(&fence.owner, fence.epoch, fence.lease_until_ms))
}

pub(super) fn admit(
    db: &Connection,
    req: &PostDebitRequest,
    clock: &dyn ClockPort,
) -> Result<PermitAdmission, ApplicationError> {
    let live = breaker(db, &req.endpoint_key)?;
    let (id, prior_clock) = db
        .query_row(
            "SELECT next_id, last_clock_ms FROM permit_clock WHERE singleton = 1",
            [],
            |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)),
        )
        .map_err(sql_error)?;
    let endpoint_floor = circuit::updated_floor(db, &req.endpoint_key)?;
    let now = clock.now_ms().max(prior_clock).max(endpoint_floor);
    let timestamp = i64::try_from(now)
        .map_err(|_| ApplicationError::InvalidArgs("POST timestamp out of range".into()))?;
    if let Some(denial) = check_breaker(req, &live, timestamp) {
        return Ok(denial);
    }
    if let Some(reason) = time_gate(req, now) {
        return Ok(PermitAdmission::Denied(reason));
    }
    spend(db, req, id, now)
}

fn spend(
    db: &Connection,
    req: &PostDebitRequest,
    id: u64,
    now: u64,
) -> Result<PermitAdmission, ApplicationError> {
    if let Some(reason) = session::mark_debounce(db, req, now)? {
        return Ok(PermitAdmission::Denied(reason));
    }
    let debit = match usage::Debit::resolve(db, req, now)? {
        Ok(debit) => debit,
        Err(reason) => return Ok(PermitAdmission::Denied(reason)),
    };
    if !debit.has_capacity(db, req, now)? {
        return Ok(PermitAdmission::Denied(SkipReason::Budget));
    }
    session::save_debounce(db, req, now)?;
    debit.consume(db, req, id, now)?;
    Ok(PermitAdmission::Admitted(CommittedPermit {
        id,
        scope: req.grant.scope.clone(),
        charged_ms: now,
        consumed: true,
    }))
}

fn check_breaker(
    req: &PostDebitRequest,
    live: &BreakerState,
    timestamp: i64,
) -> Option<PermitAdmission> {
    if BreakerFence::capture(live) != req.fence
        || matches!(live.mode, BreakerMode::Open)
        || req.fence.lease_until_ms.is_some_and(|end| timestamp > end)
    {
        return Some(match live.trip_origin {
            Some(TripOrigin::Auth) => PermitAdmission::AuthOrigin,
            Some(TripOrigin::Transport) => PermitAdmission::TransportOrigin,
            None => PermitAdmission::Denied(SkipReason::BreakerDenied),
        });
    }
    (timestamp < live.retry_until_ms).then_some(PermitAdmission::Denied(SkipReason::RetryAfter))
}

fn time_gate(req: &PostDebitRequest, now: u64) -> Option<SkipReason> {
    let grant = &req.grant;
    [
        (!grant.durable_available, SkipReason::DurableUnavailable),
        (!grant.breaker_allowed, SkipReason::BreakerDenied),
        (now < grant.retry_until_ms, SkipReason::RetryAfter),
        (now > grant.deadline_ms, SkipReason::DeadlineExpired),
    ]
    .into_iter()
    .find_map(|(denied, reason)| denied.then_some(reason))
}

struct PermitRow {
    operation_id: String,
    charged_ms: u64,
    scope_json: String,
    fence_json: String,
    completed: bool,
    embargo_json: Option<String>,
}

fn stored_permit(
    db: &Connection,
    endpoint: &str,
    permit: &CommittedPermit,
    fence: &BreakerFence,
) -> Result<Option<PermitRow>, ApplicationError> {
    if !permit.consumed {
        return Ok(None);
    }
    let row = db.query_row(
        "SELECT operation_id, charged_ms, scope_json, fence_json, completed, embargo_json FROM endpoint_debits
         WHERE endpoint_key = ?1 AND permit_id = ?2", params![endpoint, permit.id],
        read_permit,
    ).optional().map_err(sql_error)?;
    let scope = encode(&Scope(permit.scope.clone()))?;
    let fence = fence_value(fence)?;
    Ok(row.filter(|r| {
        r.charged_ms == permit.charged_ms && r.scope_json == scope && r.fence_json == fence
    }))
}

fn read_permit(row: &rusqlite::Row<'_>) -> rusqlite::Result<PermitRow> {
    Ok(PermitRow {
        operation_id: row.get("operation_id")?,
        charged_ms: row.get("charged_ms")?,
        scope_json: row.get("scope_json")?,
        fence_json: row.get("fence_json")?,
        completed: row.get("completed")?,
        embargo_json: row.get("embargo_json")?,
    })
}
