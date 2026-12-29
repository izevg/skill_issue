//! Classification of authenticated synthetic probe responses.

use skill_issue_domain::breaker::{CompletionOutcome, RetryAfterDiagnostic, parse_retry_after};

use super::ProbeStatus;
use super::probe_degraded_or_err;
use crate::ApplicationError;
use crate::ports::{ProbeMode, ScorerWireOutcome};

fn classify_429_probe(
    retry_after_raw: Option<&str>,
    strict: bool,
    now_i64: i64,
    cooldown_ms: i64,
) -> (CompletionOutcome, Result<ProbeStatus, ApplicationError>) {
    let parsed = retry_after_raw.map(|h| parse_retry_after(h, now_i64, cooldown_ms));
    let delta = parsed.map(|(ms, _)| ms);
    let detail = if parsed.is_some_and(|(_, d)| d == RetryAfterDiagnostic::OverflowSaturated) {
        "HTTP 429 during doctor probe (retry_after_overflow_saturated)"
    } else {
        "HTTP 429 during doctor probe"
    };
    (
        CompletionOutcome::Http429 {
            retry_after_ms: delta,
        },
        probe_degraded_or_err(strict, "rate_limited", detail),
    )
}

pub(super) fn classify_probe_wire(
    wire: ScorerWireOutcome,
    mode: ProbeMode,
    strict: bool,
    now_i64: i64,
    cooldown_ms: i64,
) -> (CompletionOutcome, Result<ProbeStatus, ApplicationError>) {
    match wire {
        ScorerWireOutcome::Scores(_) => (CompletionOutcome::Success, Ok(ProbeStatus::Ok(mode))),
        ScorerWireOutcome::Unsupported { status, .. } if mode == ProbeMode::Noul => {
            let res = if strict {
                Err(ApplicationError::ScorerUnavailable {
                    reason: "noul_unsupported".into(),
                    detail: format!("HTTP {status}: noul primitive unsupported"),
                })
            } else {
                Ok(ProbeStatus::NoulUnsupported { status })
            };
            (CompletionOutcome::Parse, res)
        }
        ScorerWireOutcome::Unsupported { status, detail } => (
            CompletionOutcome::Parse,
            probe_degraded_or_err(
                strict,
                "choice_unsupported",
                &format!("HTTP {status}: {detail}"),
            ),
        ),
        ScorerWireOutcome::AuthError { status, detail } => (
            CompletionOutcome::Auth,
            Err(ApplicationError::ScorerAuthFailed(format!(
                "HTTP {status}: {detail}"
            ))),
        ),
        ScorerWireOutcome::TransportPolicyDenied(detail) => (
            CompletionOutcome::LocalPolicyDenied,
            Err(ApplicationError::ScorerTransportPolicyDenied(
                detail.to_string(),
            )),
        ),
        ScorerWireOutcome::Http429 { retry_after_raw } => {
            classify_429_probe(retry_after_raw.as_deref(), strict, now_i64, cooldown_ms)
        }
        other => classify_transient_probe_wire(other, strict),
    }
}

fn classify_transient_probe_wire(
    wire: ScorerWireOutcome,
    strict: bool,
) -> (CompletionOutcome, Result<ProbeStatus, ApplicationError>) {
    match wire {
        ScorerWireOutcome::Timeout => (
            CompletionOutcome::Timeout,
            probe_degraded_or_err(strict, "transport", "doctor probe timed out"),
        ),
        ScorerWireOutcome::Http5xx { status, detail } => (
            CompletionOutcome::Http5xx,
            probe_degraded_or_err(strict, "transport", &format!("HTTP {status}: {detail}")),
        ),
        ScorerWireOutcome::Transport(detail) => (
            CompletionOutcome::Transport,
            probe_degraded_or_err(strict, "transport", &detail),
        ),
        ScorerWireOutcome::ParseError(detail) => (
            CompletionOutcome::Parse,
            probe_degraded_or_err(strict, "bad_response", &detail),
        ),
        _ => (
            CompletionOutcome::Parse,
            probe_degraded_or_err(strict, "bad_response", "unexpected probe outcome"),
        ),
    }
}
