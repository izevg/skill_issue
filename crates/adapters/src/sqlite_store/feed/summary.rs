use std::collections::BTreeMap;

use rusqlite::{Connection, Row};
use skill_issue_application::ApplicationError;

use crate::sqlite_store::rows;

/// Current delivery and activity of one durable session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSessionSummary {
    pub parent_session_pk: Option<String>,
    pub active_phase: String,
    pub recommended_count: u64,
    pub load_requested_count: u64,
    pub delivered_count: u64,
    pub unknown_count: u64,
    pub deactivated_count: u64,
    pub static_baseline_est: Option<i64>,
    pub net_tokens_saved_est: Option<i64>,
    pub updated_at_ms: i64,
    pub last_event_at_ms: Option<u64>,
}

pub(super) fn sessions(
    db: &Connection,
    now_ms: i64,
) -> Result<BTreeMap<String, UiSessionSummary>, ApplicationError> {
    let all = rows(
        db,
        "WITH bindings AS (
            SELECT session_pk,
                COUNT(*) FILTER (WHERE delivery_state = 'recommended') AS recommended,
                COUNT(*) FILTER (WHERE delivery_state = 'load_requested') AS pending,
                COUNT(*) FILTER (WHERE delivery_state = 'delivered') AS delivered,
                COUNT(*) FILTER (WHERE delivery_state = 'unknown') AS unknown,
                COUNT(*) FILTER (WHERE delivery_state = 'stale') AS deactivated
            FROM session_skill_states GROUP BY session_pk
         ), savings AS (
            SELECT session_pk,
                   SUM(tokens_saved_est) FILTER (WHERE event_kind = 'static_baseline') AS baseline,
                   SUM(tokens_saved_est) FILTER (WHERE event_kind = 'static_baseline')
                   - COALESCE(SUM(tokens_spent_est) FILTER (
                        WHERE event_kind IN ('recommendation', 'loaded_skill', 'scorer_call')
                     ), 0) AS net
            FROM telemetry_events WHERE session_pk IS NOT NULL GROUP BY session_pk
         ), events AS (
            SELECT session_pk, MAX(created_at_ms) AS last_at
            FROM state_events WHERE session_pk IS NOT NULL GROUP BY session_pk
         )
         SELECT s.session_pk, s.parent_session_pk,
            CASE
                WHEN s.active_phase <> 'idle' THEN s.active_phase
                WHEN EXISTS (
                    SELECT 1 FROM turn_reservations r WHERE r.session_pk = s.session_pk
                    AND r.context_generation = s.context_generation
                    AND r.scorer_owner IS NOT NULL AND r.finalized = 0 AND r.owner_expires_ms >= ?1
                ) THEN 'scoring'
                WHEN b.pending > 0 THEN 'loading'
                ELSE s.active_phase
            END,
            COALESCE(b.recommended, 0), COALESCE(b.pending, 0), COALESCE(b.delivered, 0),
            COALESCE(b.unknown, 0), COALESCE(b.deactivated, 0), savings.baseline, savings.net,
            s.updated_at_ms, events.last_at
         FROM sessions s LEFT JOIN bindings b USING (session_pk)
         LEFT JOIN savings USING (session_pk) LEFT JOIN events USING (session_pk)",
        [now_ms],
        summary,
    )?;
    Ok(all.into_iter().collect())
}

fn summary(row: &Row<'_>) -> rusqlite::Result<(String, UiSessionSummary)> {
    let [
        recommended_count,
        load_requested_count,
        delivered_count,
        unknown_count,
        deactivated_count,
    ] = delivery_counts(row)?;
    Ok((
        row.get(0)?,
        UiSessionSummary {
            parent_session_pk: row.get(1)?,
            active_phase: row.get(2)?,
            recommended_count,
            load_requested_count,
            delivered_count,
            unknown_count,
            deactivated_count,
            static_baseline_est: row.get(8)?,
            net_tokens_saved_est: row.get(9)?,
            updated_at_ms: row.get(10)?,
            last_event_at_ms: row.get(11)?,
        },
    ))
}

fn delivery_counts(row: &Row<'_>) -> rusqlite::Result<[u64; 5]> {
    Ok([
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ])
}
