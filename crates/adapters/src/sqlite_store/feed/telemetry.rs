use rusqlite::{Connection, Row, params};
use serde_json::{Value, json};
use skill_issue_application::{
    ApplicationError,
    ports::{PromptReservationOutcome, ReservePromptRequest, RuntimeTelemetry},
};
use skill_issue_domain::session::SessionRef;

use crate::sqlite_store::{SqliteStore, catalog, rows, session, sql_error};

pub(in crate::sqlite_store) fn reservation(
    db: &Connection,
    req: &ReservePromptRequest,
    outcome: &PromptReservationOutcome,
    now_ms: i64,
) -> Result<(), ApplicationError> {
    let observation = match outcome {
        PromptReservationOutcome::Duplicate => RuntimeTelemetry::DuplicateSuppression { count: 1 },
        PromptReservationOutcome::Reserved { .. } => RuntimeTelemetry::StaticBaseline {
            tokens_est: catalog::static_catalog_token_estimate(
                db,
                &req.session.scope.project_root,
            )?,
        },
        PromptReservationOutcome::InFlight => return Ok(()),
    };
    write(db, Some(&req.session), observation, now_ms)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatencyPercentiles {
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
}

#[derive(Default)]
struct Sample {
    latency_ms: Option<u64>,
    baseline: u64,
    spent: u64,
    count: u64,
}

pub(in crate::sqlite_store) fn write(
    db: &Connection,
    target: Option<&SessionRef>,
    observation: RuntimeTelemetry,
    now: i64,
) -> Result<(), ApplicationError> {
    use RuntimeTelemetry::*;
    let (kind, status, sample) = match observation {
        CacheLookup { hit } => ("cache_lookup", flag(hit, "hit", "miss"), Sample::default()),
        DuplicateSuppression { count } => (
            "duplicate_suppression",
            "observed",
            Sample {
                count,
                ..Sample::default()
            },
        ),
        ScorerCall {
            latency_ms,
            tokens_est,
        } => (
            "scorer_call",
            "observed",
            Sample {
                latency_ms: Some(latency_ms),
                spent: tokens_est,
                ..Sample::default()
            },
        ),
        OperationLatency { latency_ms } => (
            "operation_latency",
            "observed",
            Sample {
                latency_ms: Some(latency_ms),
                ..Sample::default()
            },
        ),
        Abstention { abstained } => (
            "abstention",
            flag(abstained, "yes", "no"),
            Sample::default(),
        ),
        StaticBaseline { tokens_est } => (
            "static_baseline",
            "estimated",
            Sample {
                baseline: tokens_est,
                ..Sample::default()
            },
        ),
        Recommendation { tokens_est } => ("recommendation", "estimated", spend(tokens_est)),
        LoadedSkill { tokens_est } => ("loaded_skill", "estimated", spend(tokens_est)),
    };
    db.execute(
        "INSERT INTO telemetry_events
         (session_pk, event_kind, status, latency_ms, tokens_saved_est, tokens_spent_est, detail_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, json_object('count', ?7), ?8)",
        params![target.map(|session| session::pk(&session.key)), kind, status,
            sample.latency_ms, sample.baseline, sample.spent, sample.count, now],
    ).map_err(sql_error)?;
    Ok(())
}

fn flag(value: bool, yes: &'static str, no: &'static str) -> &'static str {
    if value { yes } else { no }
}

fn spend(tokens: u64) -> Sample {
    Sample {
        spent: tokens,
        ..Sample::default()
    }
}

struct Metrics {
    scorer_calls: u64,
    cache_lookups: u64,
    cache_hits: u64,
    scored: u64,
    abstentions: u64,
    duplicates: u64,
    tokens: TokenEstimates,
}

struct TokenEstimates {
    baseline: Option<i64>,
    recommendations: Option<i64>,
    loaded: Option<i64>,
    scorer: Option<i64>,
}

fn aggregates(db: &Connection, cutoff: u64) -> Result<Metrics, ApplicationError> {
    db.query_row(
        "SELECT COUNT(*) FILTER (WHERE event_kind = 'scorer_call'),
                COUNT(*) FILTER (WHERE event_kind = 'cache_lookup'),
                COUNT(*) FILTER (WHERE event_kind = 'cache_lookup' AND status = 'hit'),
                COUNT(*) FILTER (WHERE event_kind = 'abstention'),
                COUNT(*) FILTER (WHERE event_kind = 'abstention' AND status = 'yes'),
                COALESCE(SUM(json_extract(detail_json, '$.count'))
                    FILTER (WHERE event_kind = 'duplicate_suppression'), 0),
                SUM(tokens_saved_est) FILTER (WHERE event_kind = 'static_baseline'),
                SUM(tokens_spent_est) FILTER (WHERE event_kind = 'recommendation'),
                SUM(tokens_spent_est) FILTER (WHERE event_kind = 'loaded_skill'),
                SUM(tokens_spent_est) FILTER (WHERE event_kind = 'scorer_call')
         FROM telemetry_events WHERE created_at_ms >= ?1",
        [cutoff],
        |row| {
            Ok(Metrics {
                scorer_calls: row.get(0)?,
                cache_lookups: row.get(1)?,
                cache_hits: row.get(2)?,
                scored: row.get(3)?,
                abstentions: row.get(4)?,
                duplicates: row.get(5)?,
                tokens: token_estimates(row)?,
            })
        },
    )
    .map_err(sql_error)
}

fn token_estimates(row: &Row<'_>) -> rusqlite::Result<TokenEstimates> {
    Ok(TokenEstimates {
        baseline: row.get(6)?,
        recommendations: row.get(7)?,
        loaded: row.get(8)?,
        scorer: row.get(9)?,
    })
}

pub(super) fn metrics(db: &Connection, cutoff: u64, hours: u64) -> Result<Value, ApplicationError> {
    let totals = aggregates(db, cutoff)?;
    let latency = percentiles(rows(
        db,
        "SELECT latency_ms FROM verdict_ledger WHERE created_at_ms >= ?1 AND latency_ms IS NOT NULL
         UNION ALL SELECT latency_ms FROM telemetry_events WHERE created_at_ms >= ?1
            AND event_kind = 'operation_latency' AND latency_ms IS NOT NULL
         ORDER BY latency_ms",
        [cutoff],
        |row| row.get(0),
    )?);
    let tokens = totals.tokens;
    let saved = tokens.baseline.map(|baseline| {
        [tokens.recommendations, tokens.loaded, tokens.scorer]
            .into_iter()
            .flatten()
            .fold(baseline, i64::saturating_sub)
    });
    Ok(json!({
        "window_hours": hours,
        "scorer_calls": totals.scorer_calls,
        "abstention_rate": ratio(totals.abstentions, totals.scored),
        "latency_p50_ms": latency.p50_ms,
        "latency_p95_ms": latency.p95_ms,
        "cache_hit_rate": ratio(totals.cache_hits, totals.cache_lookups),
        "duplicate_suppressions": totals.duplicates,
        "static_baseline_est": tokens.baseline,
        "runtime_recommendations_est": tokens.recommendations,
        "loaded_skills_est": tokens.loaded,
        "scorer_tokens_est": tokens.scorer,
        "net_tokens_saved_est": saved,
    }))
}

fn ratio(count: u64, total: u64) -> Option<f64> {
    (total != 0).then_some(count as f64 / total as f64)
}

pub(super) fn scorer_latency(
    db: &Connection,
    cutoff: u64,
) -> Result<LatencyPercentiles, ApplicationError> {
    rows(
        db,
        "SELECT latency_ms FROM telemetry_events WHERE created_at_ms >= ?1
         AND event_kind = 'scorer_call' AND latency_ms IS NOT NULL ORDER BY latency_ms",
        [cutoff],
        |row| row.get(0),
    )
    .map(percentiles)
}

fn percentiles(values: Vec<f64>) -> LatencyPercentiles {
    let quantile = |percentile: usize| {
        let rank = (values.len() * percentile).div_ceil(100);
        rank.checked_sub(1)
            .and_then(|index| values.get(index))
            .copied()
    };
    LatencyPercentiles {
        p50_ms: quantile(50),
        p95_ms: quantile(95),
    }
}

impl SqliteStore {
    /// Records a redacted observation with the store's trusted observation timestamp.
    pub fn record_telemetry(
        &self,
        target: Option<&SessionRef>,
        observation: RuntimeTelemetry,
    ) -> Result<(), ApplicationError> {
        self.write(|db| write(db, target, observation, self.now_i64()))
    }

    /// Returns the nearest-rank latency percentiles for observed scorer calls.
    pub fn ui_scorer_latency(&self, hours: u64) -> Result<LatencyPercentiles, ApplicationError> {
        self.read(|db| {
            scorer_latency(
                db,
                self.now_ms()
                    .saturating_sub(hours.saturating_mul(3_600_000)),
            )
        })
    }
}
