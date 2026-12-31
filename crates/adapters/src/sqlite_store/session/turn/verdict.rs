use rusqlite::{Connection, params};
use serde::Serialize;
use skill_issue_application::{
    ApplicationError,
    ports::{RuntimeTelemetry, ScoredTurnCommit, SkippedTurnCommit},
};
use skill_issue_domain::{
    activation::PackReason,
    governor::SkipReason,
    session::{CommittedTurnDecision, SessionRef},
};

use super::super::{encode, pk, sql_error};
use crate::sqlite_store::feed::telemetry;

pub(super) fn record_suppressions(
    db: &Connection,
    target: &SessionRef,
    count: u64,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    if count == 0 {
        return Ok(());
    }
    telemetry::write(
        db,
        Some(target),
        RuntimeTelemetry::DuplicateSuppression { count },
        now_ms,
    )
}

struct Verdict<'a> {
    target: &'a SessionRef,
    seq: u64,
    event_ms: i64,
    status: &'static str,
    method: &'static str,
    reason: String,
    required: Vec<&'a str>,
    optional: Vec<&'a str>,
}

pub(super) fn scored(
    db: &Connection,
    commit: &ScoredTurnCommit,
    decision: &CommittedTurnDecision,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    let required: Vec<&str> = decision
        .required
        .iter()
        .map(|key| key.skill_id.as_str())
        .collect();
    let optional: Vec<&str> = decision
        .optional
        .iter()
        .map(|key| key.skill_id.as_str())
        .collect();
    let status = if required.is_empty() && optional.is_empty() {
        "no_skill_needed"
    } else {
        "scored"
    };
    write(
        db,
        &Verdict {
            target: &commit.session,
            seq: commit.turn_seq,
            event_ms: commit.event_ts_ms,
            status,
            method: "systemone",
            reason: String::new(),
            required,
            optional,
        },
        now_ms,
    )?;
    telemetry::write(
        db,
        Some(&commit.session),
        RuntimeTelemetry::Abstention {
            abstained: decision.reason == PackReason::Abstention,
        },
        now_ms,
    )?;
    telemetry::write(
        db,
        Some(&commit.session),
        RuntimeTelemetry::Recommendation {
            tokens_est: (decision.frame.len() as u64).div_ceil(4),
        },
        now_ms,
    )
}

pub(super) fn skipped(
    db: &Connection,
    commit: &SkippedTurnCommit,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    write(
        db,
        &Verdict {
            target: &commit.session,
            seq: commit.turn_seq,
            event_ms: commit.event_ts_ms,
            status: "unavailable",
            method: "none",
            reason: encode(&SkipValue(commit.reason))?
                .trim_matches('"')
                .to_owned(),
            required: Vec::new(),
            optional: Vec::new(),
        },
        now_ms,
    )
}

fn write(db: &Connection, verdict: &Verdict<'_>, now_ms: i64) -> Result<(), ApplicationError> {
    let id = pk(&verdict.target.key);
    let generation = verdict.target.generation;
    let latency_ms =
        (now_ms >= verdict.event_ms).then_some(now_ms.saturating_sub(verdict.event_ms));
    db.execute(
        "INSERT OR IGNORE INTO verdict_ledger (session_pk, turn_key, context_generation, turn_seq,
         status, method, reason, required_json, optional_json, created_at_ms, latency_ms)
         SELECT session_pk, turn_key, context_generation, turn_seq, ?4, ?5, ?6, ?7, ?8, ?9, ?10
         FROM turn_reservations WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3",
        params![
            id,
            generation,
            verdict.seq,
            verdict.status,
            verdict.method,
            verdict.reason,
            encode(&verdict.required)?,
            encode(&verdict.optional)?,
            now_ms,
            latency_ms
        ],
    )
    .map_err(sql_error)?;
    db.execute(
        "UPDATE turn_reservations
         SET finalized = 1, scorer_owner = NULL, owner_expires_ms = NULL
         WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3",
        params![id, generation, verdict.seq],
    )
    .map_err(sql_error)?;
    Ok(())
}

#[derive(Serialize)]
struct SkipValue(#[serde(with = "SkipCode")] SkipReason);

#[derive(Serialize)]
#[serde(remote = "SkipReason", rename_all = "snake_case")]
enum SkipCode {
    ObservationOnly,
    AuthFailed,
    PreflightDenied,
    Duplicate,
    Empty,
    StableAck,
    Debounced,
    #[serde(rename = "invocation_budget")]
    Budget,
    RetryAfter,
    BreakerDenied,
    DeadlineExpired,
    DurableUnavailable,
    InFlight,
}
