use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use skill_issue_application::{
    ApplicationError,
    ports::{
        BreakerFence, BreakerFinalizeRequest, ClaimProbeRequest, ClaimedProbe, ClockPort,
        FenceResult,
    },
};
use skill_issue_domain::{
    breaker::{BreakerMode, BreakerState, CompletionOutcome, ProbeLease, TripOrigin, claim_probe},
    governor::CommittedPermit,
};

use super::{PermitRow, stored_permit};
use crate::sqlite_store::{decode, encode, feed, sql_error};

#[derive(Deserialize, Serialize)]
struct State {
    mode: String,
    failures: u32,
    opened: Option<i64>,
    until: i64,
    retry: i64,
    owner: Option<String>,
    lease: i64,
    epoch: u64,
    origin: Option<String>,
}

impl From<&BreakerState> for State {
    fn from(state: &BreakerState) -> Self {
        let (mode, owner, lease) = match &state.mode {
            BreakerMode::Closed => ("closed", None, 0),
            BreakerMode::Open => ("open", None, 0),
            BreakerMode::HalfOpen(lease) => {
                ("half_open", Some(lease.owner.clone()), lease.lease_until_ms)
            }
        };
        let origin = state.trip_origin.map(|origin| match origin {
            TripOrigin::Auth => "auth".to_owned(),
            TripOrigin::Transport => "transport".to_owned(),
        });
        Self {
            mode: mode.into(),
            failures: state.consecutive_failures,
            opened: state.opened_at_ms,
            until: state.open_until_ms,
            retry: state.retry_until_ms,
            owner,
            lease,
            epoch: state.epoch,
            origin,
        }
    }
}

impl State {
    fn into_breaker(self) -> Result<BreakerState, ApplicationError> {
        let invalid = || ApplicationError::StoreCorrupt("Invalid circuit breaker state".into());
        let mode = match self.mode.as_str() {
            "closed" => BreakerMode::Closed,
            "open" => BreakerMode::Open,
            "half_open" => BreakerMode::HalfOpen(ProbeLease {
                owner: self.owner.ok_or_else(invalid)?,
                epoch: self.epoch,
                lease_until_ms: self.lease,
            }),
            _ => return Err(invalid()),
        };
        let origin = match self.origin.as_deref() {
            None => None,
            Some("auth") => Some(TripOrigin::Auth),
            Some("transport") => Some(TripOrigin::Transport),
            _ => return Err(invalid()),
        };
        Ok(BreakerState {
            mode,
            trip_origin: origin,
            epoch: self.epoch,
            consecutive_failures: self.failures,
            opened_at_ms: self.opened,
            open_until_ms: self.until,
            retry_until_ms: self.retry,
        })
    }
}

pub(in crate::sqlite_store) fn breaker(
    db: &Connection,
    endpoint: &str,
) -> Result<BreakerState, ApplicationError> {
    let row = db
        .query_row(
            "SELECT state, consecutive_fails, opened_at_ms, open_until_ms, retry_until_ms,
          probe_owner, probe_lease_until_ms, probe_epoch, trip_origin
         FROM circuit_breaker WHERE endpoint_key = ?1",
            [endpoint],
            read_state,
        )
        .optional()
        .map_err(sql_error)?;
    row.map_or_else(|| Ok(BreakerState::closed()), State::into_breaker)
}

fn read_state(row: &rusqlite::Row<'_>) -> rusqlite::Result<State> {
    Ok(State {
        mode: row.get("state")?,
        failures: row.get("consecutive_fails")?,
        opened: row.get("opened_at_ms")?,
        until: row.get("open_until_ms")?,
        retry: row.get("retry_until_ms")?,
        owner: row.get("probe_owner")?,
        lease: row.get("probe_lease_until_ms")?,
        epoch: row.get("probe_epoch")?,
        origin: row.get("trip_origin")?,
    })
}

fn save(
    db: &Connection,
    endpoint: &str,
    state: &BreakerState,
    now_ms: i64,
    outcome: Option<CompletionOutcome>,
) -> Result<(), ApplicationError> {
    let row = State::from(state);
    let error = outcome.and_then(error_kind);
    db.execute(
        "INSERT INTO circuit_breaker (endpoint_key, state, consecutive_fails, opened_at_ms, open_until_ms,
            retry_until_ms, probe_owner, probe_lease_until_ms, probe_epoch, trip_origin, updated_at_ms,
            last_error_kind, last_error_at_ms, last_success_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11,
            ?12, CASE WHEN ?12 IS NOT NULL THEN ?11 END, CASE WHEN ?13 AND ?12 IS NULL THEN ?11 END)
         ON CONFLICT(endpoint_key) DO UPDATE SET state = excluded.state, consecutive_fails = excluded.consecutive_fails,
            opened_at_ms = excluded.opened_at_ms, open_until_ms = excluded.open_until_ms,
            retry_until_ms = MAX(circuit_breaker.retry_until_ms, excluded.retry_until_ms),
            probe_owner = excluded.probe_owner, probe_lease_until_ms = excluded.probe_lease_until_ms,
            probe_epoch = excluded.probe_epoch, trip_origin = excluded.trip_origin,
            updated_at_ms = MAX(circuit_breaker.updated_at_ms, excluded.updated_at_ms),
            last_error_kind = CASE WHEN ?13 THEN excluded.last_error_kind ELSE circuit_breaker.last_error_kind END,
            last_error_at_ms = COALESCE(excluded.last_error_at_ms, circuit_breaker.last_error_at_ms),
            last_success_at_ms = COALESCE(excluded.last_success_at_ms, circuit_breaker.last_success_at_ms)",
        params![endpoint, row.mode, row.failures, row.opened, row.until, row.retry, row.owner, row.lease, row.epoch, row.origin, now_ms,
            error, outcome.is_some()],
    ).map_err(sql_error)?;
    feed::event(
        db,
        None,
        "scorer_health_changed",
        &serde_json::json!({"state": row.mode, "epoch": row.epoch}),
        u64::try_from(now_ms).unwrap_or(0),
    )
}

fn error_kind(outcome: CompletionOutcome) -> Option<&'static str> {
    Some(match outcome {
        CompletionOutcome::Success => return None,
        CompletionOutcome::Transport => "transport",
        CompletionOutcome::Timeout => "timeout",
        CompletionOutcome::Http5xx => "transient_http",
        CompletionOutcome::Parse => "parse",
        CompletionOutcome::Http429 { .. } => "http_429",
        CompletionOutcome::Http3xx => "http_3xx",
        CompletionOutcome::Auth => "auth",
        CompletionOutcome::LocalPolicyDenied => "local_policy_denied",
    })
}

pub(super) fn record_endpoint_clock(
    db: &Connection,
    endpoint: &str,
    now_ms: u64,
) -> Result<(), ApplicationError> {
    db.execute(
        "INSERT INTO endpoint_clocks (endpoint_key, last_clock_ms) VALUES (?1, ?2)
         ON CONFLICT(endpoint_key) DO UPDATE SET last_clock_ms = MAX(last_clock_ms, excluded.last_clock_ms)",
        params![endpoint, now_ms],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(super) fn updated_floor(db: &Connection, endpoint: &str) -> Result<u64, ApplicationError> {
    let raw: i64 = db
        .query_row(
            "SELECT MAX(
                COALESCE((SELECT updated_at_ms FROM circuit_breaker WHERE endpoint_key = ?1), 0),
                COALESCE((SELECT last_clock_ms FROM endpoint_clocks WHERE endpoint_key = ?1), 0)
            )",
            [endpoint],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    Ok(u64::try_from(raw.max(0)).unwrap_or(0))
}

fn clock_floor(db: &Connection, endpoint: &str, now: i64) -> Result<i64, ApplicationError> {
    db.query_row(
        "SELECT MAX(
            ?2,
            COALESCE((SELECT updated_at_ms FROM circuit_breaker WHERE endpoint_key = ?1), 0),
            COALESCE((SELECT last_clock_ms FROM endpoint_clocks WHERE endpoint_key = ?1), 0)
        )",
        params![endpoint, now],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

pub(in crate::sqlite_store) fn claim(
    db: &Connection,
    req: &ClaimProbeRequest,
    clock: &dyn ClockPort,
) -> Result<Option<ClaimedProbe>, ApplicationError> {
    let live = breaker(db, &req.endpoint_key)?;
    let sampled = i64::try_from(clock.now_ms()).unwrap_or(i64::MAX);
    let now = clock_floor(db, &req.endpoint_key, sampled)?;
    if now < live.retry_until_ms {
        return Ok(None);
    }
    let Some(next) = claim_probe(&live, req.params, &req.owner, now) else {
        return Ok(None);
    };
    save(db, &req.endpoint_key, &next, now, None)?;
    record_endpoint_clock(
        db,
        &req.endpoint_key,
        u64::try_from(now.max(0)).unwrap_or(0),
    )?;
    Ok(Some(ClaimedProbe {
        epoch: next.epoch,
        breaker: next,
        owner: req.owner.clone(),
    }))
}

fn valid_primary(db: &Connection, req: &BreakerFinalizeRequest) -> Result<bool, ApplicationError> {
    match &req.permit {
        Some(permit) => Ok(
            stored_permit(db, &req.endpoint_key, permit, &req.fence)?.is_some_and(|row| {
                !row.completed && i128::from(req.now_ms) >= i128::from(row.charged_ms)
            }),
        ),
        None => {
            Ok(req.fence.owner.is_some() && req.outcome == CompletionOutcome::LocalPolicyDenied)
        }
    }
}

fn verify_pair(
    db: &Connection,
    req: &BreakerFinalizeRequest,
    permit: &CommittedPermit,
) -> Result<Option<PermitRow>, ApplicationError> {
    let Some(primary) = req
        .permit
        .as_ref()
        .filter(|primary| primary.id != permit.id && primary.scope == permit.scope)
    else {
        return Ok(None);
    };
    if req.fence.owner.is_some() {
        return Ok(None);
    }
    let Some(primary) = stored_permit(db, &req.endpoint_key, primary, &req.fence)? else {
        return Ok(None);
    };
    Ok(stored_permit(db, &req.endpoint_key, permit, &req.fence)?
        .filter(|other| other.operation_id == primary.operation_id))
}

fn authorized_transition(
    db: &Connection,
    req: &BreakerFinalizeRequest,
    current: &BreakerState,
) -> Result<Option<BreakerState>, ApplicationError> {
    if !valid_primary(db, req)? {
        return Ok(None);
    }
    if let Some(auth) = &req.paired_auth
        && !verify_pair(db, req, auth)?.is_some_and(|row| !row.completed)
    {
        return Ok(None);
    }
    if let Some(permit) = &req.after_embargo {
        return after_embargo(db, req, current, permit);
    }
    if BreakerFence::capture(current) != req.fence {
        return Ok(None);
    }
    Ok(req.complete(current, None))
}

fn after_embargo(
    db: &Connection,
    req: &BreakerFinalizeRequest,
    current: &BreakerState,
    permit: &CommittedPermit,
) -> Result<Option<BreakerState>, ApplicationError> {
    let Some(receipt) = verify_pair(db, req, permit)?.and_then(|row| row.embargo_json) else {
        return Ok(None);
    };
    let embargo = decode::<State>(&receipt)?.into_breaker()?;
    Ok(req.complete(current, Some(&embargo)))
}

pub(in crate::sqlite_store) fn complete(
    db: &Connection,
    req: &BreakerFinalizeRequest,
    clock: &dyn ClockPort,
) -> Result<FenceResult<BreakerState>, ApplicationError> {
    let sampled = i64::try_from(clock.now_ms()).unwrap_or(i64::MAX);
    let now_ms = clock_floor(db, &req.endpoint_key, sampled)?;
    let req = BreakerFinalizeRequest {
        now_ms,
        ..req.clone()
    };
    let current = breaker(db, &req.endpoint_key)?;
    let Some(next) = authorized_transition(db, &req, &current)? else {
        return Ok(FenceResult::StaleFence);
    };
    let diagnostic = req
        .paired_auth
        .as_ref()
        .map_or(req.outcome, |_| CompletionOutcome::Auth);
    save(db, &req.endpoint_key, &next, now_ms, Some(diagnostic))?;
    record_endpoint_clock(
        db,
        &req.endpoint_key,
        u64::try_from(now_ms.max(0)).unwrap_or(0),
    )?;
    finish_permits(db, &req, &next)?;
    Ok(FenceResult::Accepted(next))
}

fn finish_permits(
    db: &Connection,
    req: &BreakerFinalizeRequest,
    next: &BreakerState,
) -> Result<(), ApplicationError> {
    let embargo = matches!(req.outcome, CompletionOutcome::Http429 { .. })
        .then(|| encode(&State::from(next)))
        .transpose()?;
    if let Some(permit) = &req.permit {
        db.execute(
            "UPDATE endpoint_debits SET completed = 1, embargo_json = ?2 WHERE permit_id = ?1",
            params![permit.id, embargo],
        )
        .map_err(sql_error)?;
    }
    if let Some(permit) = &req.paired_auth {
        db.execute(
            "UPDATE endpoint_debits SET completed = 1 WHERE permit_id = ?1",
            [permit.id],
        )
        .map_err(sql_error)?;
    }
    Ok(())
}
