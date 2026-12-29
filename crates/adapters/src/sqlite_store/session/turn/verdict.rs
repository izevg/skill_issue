use rusqlite::{Connection, params};
use serde::Serialize;
use skill_issue_application::{
    ApplicationError,
    ports::{ScoredTurnCommit, SkippedTurnCommit},
};
use skill_issue_domain::{
    activation::Tier,
    governor::SkipReason,
    session::{SessionRef, SessionState},
};

use super::super::{encode, pk, sql_error};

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
    state: &SessionState,
    commit: &ScoredTurnCommit,
) -> Result<(), ApplicationError> {
    let mut verdict = Verdict {
        target: &commit.session,
        seq: commit.turn_seq,
        event_ms: commit.event_ts_ms,
        status: "scored",
        method: "systemone",
        reason: String::new(),
        required: Vec::new(),
        optional: Vec::new(),
    };
    for (key, _) in &commit.final_list {
        let Some(binding) = state
            .bindings
            .get(&key.slot_id())
            .filter(|binding| binding.last_recommended_turn == Some(commit.turn_seq))
        else {
            continue;
        };
        match binding.score.map(|score| score.tier) {
            Some(Tier::Required) => verdict.required.push(&key.skill_id),
            Some(Tier::Optional) => verdict.optional.push(&key.skill_id),
            _ => {}
        }
    }
    if verdict.required.is_empty() && verdict.optional.is_empty() {
        verdict.status = "no_skill_needed";
    }
    write(db, &verdict)
}

pub(super) fn skipped(db: &Connection, commit: &SkippedTurnCommit) -> Result<(), ApplicationError> {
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
    )
}

fn write(db: &Connection, verdict: &Verdict<'_>) -> Result<(), ApplicationError> {
    let id = pk(&verdict.target.key);
    let generation = verdict.target.generation;
    db.execute("INSERT INTO verdict_ledger (session_pk, turn_key, context_generation, turn_seq,
         status, method, reason, required_json, optional_json, created_at_ms)
         SELECT session_pk, turn_key, context_generation, turn_seq, ?4, ?5, ?6, ?7, ?8, ?9
         FROM turn_reservations WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3",
        params![id, generation, verdict.seq, verdict.status, verdict.method, verdict.reason,
            encode(&verdict.required)?, encode(&verdict.optional)?, verdict.event_ms]).map_err(sql_error)?;
    db.execute("UPDATE turn_reservations SET finalized = 1 WHERE session_pk = ?1 AND context_generation = ?2 AND turn_seq = ?3",
        params![id, generation, verdict.seq]).map_err(sql_error)?;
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
