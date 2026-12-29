//! Pure circuit breaker transitions and strict RFC 7231 `Retry-After` parser (`THM-CB-01`..`03`).

use super::model::{
    BreakerMode, BreakerParams, BreakerState, CompletionOutcome, FailureClass, ProbeLease,
    RetryAfterDiagnostic, TripOrigin,
};

const MONTHS: [(&str, u8); 12] = [
    ("Jan", 1),
    ("Feb", 2),
    ("Mar", 3),
    ("Apr", 4),
    ("May", 5),
    ("Jun", 6),
    ("Jul", 7),
    ("Aug", 8),
    ("Sep", 9),
    ("Oct", 10),
    ("Nov", 11),
    ("Dec", 12),
];

/// Weekdays indexed by `(days_since_unix_epoch + 4).rem_euclid(7)` (0 = Sun, 4 = Thu).
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Returns `true` iff a request may be admitted at `now_ms` (`THM-CB-01`).
pub fn allow_request(state: &BreakerState, now_ms: i64) -> bool {
    match &state.mode {
        BreakerMode::Closed => true,
        BreakerMode::Open => now_ms >= state.open_until_ms,
        BreakerMode::HalfOpen(lease) => now_ms > lease.lease_until_ms,
    }
}

fn open_state(
    state: &BreakerState,
    params: BreakerParams,
    origin: TripOrigin,
    failures: u32,
    now_ms: i64,
) -> BreakerState {
    BreakerState {
        mode: BreakerMode::Open,
        epoch: state.epoch.saturating_add(1),
        consecutive_failures: failures,
        opened_at_ms: Some(now_ms),
        open_until_ms: now_ms.saturating_add(params.cooldown_ms),
        retry_until_ms: state.retry_until_ms,
        trip_origin: Some(origin),
    }
}

/// Attempts to claim a single half-open probe lease from `Open` or an expired `HalfOpen`.
pub fn claim_probe(
    state: &BreakerState,
    params: BreakerParams,
    owner: &str,
    now_ms: i64,
) -> Option<BreakerState> {
    if owner.is_empty() {
        return None;
    }
    let eligible = match &state.mode {
        BreakerMode::Closed => false,
        BreakerMode::Open => now_ms >= state.open_until_ms,
        BreakerMode::HalfOpen(lease) => now_ms > lease.lease_until_ms,
    };
    if !eligible {
        return None;
    }
    let next_epoch = state.epoch.saturating_add(1);
    Some(BreakerState {
        mode: BreakerMode::HalfOpen(ProbeLease {
            owner: owner.to_string(),
            epoch: next_epoch,
            lease_until_ms: now_ms.saturating_add(params.probe_lease_ms),
        }),
        epoch: next_epoch,
        consecutive_failures: state.consecutive_failures,
        opened_at_ms: state.opened_at_ms,
        open_until_ms: state.open_until_ms,
        retry_until_ms: state.retry_until_ms,
        trip_origin: state.trip_origin,
    })
}

fn fence_matches(state: &BreakerState, owner: Option<&str>, epoch: u64, now_ms: i64) -> bool {
    match &state.mode {
        BreakerMode::Closed => epoch == state.epoch,
        BreakerMode::HalfOpen(lease) => {
            owner == Some(lease.owner.as_str())
                && epoch == lease.epoch
                && now_ms <= lease.lease_until_ms
        }
        BreakerMode::Open => false,
    }
}

/// Records a fenced successful response, preserving monotone `retry_until_ms` (`THM-CB-03`).
pub fn record_success(
    state: &BreakerState,
    owner: Option<&str>,
    epoch: u64,
    now_ms: i64,
) -> Option<BreakerState> {
    if !fence_matches(state, owner, epoch, now_ms) {
        return None;
    }
    let next_epoch = match state.mode {
        BreakerMode::Closed => state.epoch,
        BreakerMode::HalfOpen(_) => state.epoch.saturating_add(1),
        BreakerMode::Open => return None,
    };
    Some(BreakerState {
        mode: BreakerMode::Closed,
        epoch: next_epoch,
        consecutive_failures: 0,
        opened_at_ms: None,
        open_until_ms: 0,
        retry_until_ms: state.retry_until_ms,
        trip_origin: None,
    })
}

fn release_policy_denied(state: &BreakerState, params: BreakerParams, now_ms: i64) -> BreakerState {
    match state.mode {
        BreakerMode::Closed => state.clone(),
        BreakerMode::HalfOpen(_) => BreakerState {
            mode: BreakerMode::Open,
            epoch: state.epoch.saturating_add(1),
            consecutive_failures: state.consecutive_failures,
            opened_at_ms: state.opened_at_ms,
            open_until_ms: state
                .open_until_ms
                .max(now_ms.saturating_add(params.cooldown_ms)),
            retry_until_ms: state.retry_until_ms,
            trip_origin: state.trip_origin,
        },
        BreakerMode::Open => state.clone(),
    }
}

/// Unified fenced completion handling all `CompletionOutcome` variants (`THM-CB-03`).
pub fn complete_fenced(
    state: &BreakerState,
    params: BreakerParams,
    owner: Option<&str>,
    epoch: u64,
    outcome: CompletionOutcome,
    now_ms: i64,
) -> Option<BreakerState> {
    if !fence_matches(state, owner, epoch, now_ms) {
        return None;
    }
    match outcome {
        CompletionOutcome::Success => record_success(state, owner, epoch, now_ms),
        CompletionOutcome::LocalPolicyDenied | CompletionOutcome::Http3xx => {
            Some(release_policy_denied(state, params, now_ms))
        }
        CompletionOutcome::Http429 { retry_after_ms } => {
            record_http_429(state, params, owner, epoch, retry_after_ms, now_ms)
        }
        CompletionOutcome::Transport => {
            record_failure(state, params, FailureClass::Transport, owner, epoch, now_ms)
        }
        CompletionOutcome::Timeout => {
            record_failure(state, params, FailureClass::Timeout, owner, epoch, now_ms)
        }
        CompletionOutcome::Http5xx => {
            record_failure(state, params, FailureClass::Http5xx, owner, epoch, now_ms)
        }
        CompletionOutcome::Parse => {
            record_failure(state, params, FailureClass::Parse, owner, epoch, now_ms)
        }
        CompletionOutcome::Auth => {
            record_failure(state, params, FailureClass::Auth, owner, epoch, now_ms)
        }
    }
}

/// Records a fenced failure outcome (`THM-CB-02`, `THM-CB-03`).
pub fn record_failure(
    state: &BreakerState,
    params: BreakerParams,
    failure: FailureClass,
    owner: Option<&str>,
    epoch: u64,
    now_ms: i64,
) -> Option<BreakerState> {
    if !fence_matches(state, owner, epoch, now_ms) {
        return None;
    }
    if failure == FailureClass::Http429 {
        return record_http_429(state, params, owner, epoch, None, now_ms);
    }
    let Some(origin) = failure.trip_origin() else {
        return match state.mode {
            BreakerMode::Closed => Some(state.clone()),
            BreakerMode::HalfOpen(_) => record_success(state, owner, epoch, now_ms),
            BreakerMode::Open => None,
        };
    };
    let next_fails = state.consecutive_failures.saturating_add(1);
    let should_open = matches!(state.mode, BreakerMode::HalfOpen(_))
        || origin == TripOrigin::Auth
        || next_fails >= params.failure_threshold;
    if should_open {
        Some(open_state(state, params, origin, next_fails, now_ms))
    } else {
        let mut next = state.clone();
        next.consecutive_failures = next_fails;
        Some(next)
    }
}

/// Records an immediate fenced HTTP 429 embargo updating monotone `retry_until_ms`.
pub fn record_http_429(
    state: &BreakerState,
    params: BreakerParams,
    owner: Option<&str>,
    epoch: u64,
    retry_after_ms: Option<i64>,
    now_ms: i64,
) -> Option<BreakerState> {
    if !fence_matches(state, owner, epoch, now_ms) {
        return None;
    }
    let cooldown_until = now_ms.saturating_add(params.cooldown_ms);
    let header_until = retry_after_ms
        .filter(|delta| *delta > 0)
        .map_or(cooldown_until, |delta| now_ms.saturating_add(delta));
    let retry_until = state.retry_until_ms.max(cooldown_until).max(header_until);
    let next_fails = state.consecutive_failures.saturating_add(1);
    let should_open =
        matches!(state.mode, BreakerMode::HalfOpen(_)) || next_fails >= params.failure_threshold;
    let mut next = if should_open {
        open_state(state, params, TripOrigin::Transport, next_fails, now_ms)
    } else {
        let mut updated = state.clone();
        updated.consecutive_failures = next_fails;
        updated
    };
    next.retry_until_ms = retry_until;
    Some(next)
}

/// Parses `Retry-After` returning `(effective_delta_ms, diagnostic)`.
///
/// Falls back to `cooldown_ms` for empty, malformed, negative, or past headers.
pub fn parse_retry_after(
    header: &str,
    now_ms: i64,
    cooldown_ms: i64,
) -> (i64, RetryAfterDiagnostic) {
    let trimmed = header.trim();
    if trimmed.is_empty() {
        return (cooldown_ms, RetryAfterDiagnostic::MalformedFallbackCooldown);
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return parse_delta_seconds(trimmed);
    }
    match parse_imf_fixdate_ms(trimmed) {
        Some(target_ms) => {
            let delta = target_ms.saturating_sub(now_ms);
            if delta > 0 {
                (delta, RetryAfterDiagnostic::ValidHttpDate)
            } else {
                (cooldown_ms, RetryAfterDiagnostic::MalformedFallbackCooldown)
            }
        }
        None => (cooldown_ms, RetryAfterDiagnostic::MalformedFallbackCooldown),
    }
}

/// Parses a valid `Retry-After` header into a strictly positive delta in milliseconds.
pub fn parse_retry_after_delta_ms(header: &str, now_ms: i64) -> Option<i64> {
    let (delta, diag) = parse_retry_after(header, now_ms, 0);
    match diag {
        RetryAfterDiagnostic::ValidDelta
        | RetryAfterDiagnostic::ValidHttpDate
        | RetryAfterDiagnostic::OverflowSaturated => Some(delta),
        RetryAfterDiagnostic::MalformedFallbackCooldown => None,
    }
}

fn parse_delta_seconds(trimmed: &str) -> (i64, RetryAfterDiagnostic) {
    let Ok(secs) = trimmed.parse::<u128>() else {
        return (i64::MAX, RetryAfterDiagnostic::OverflowSaturated);
    };
    let Some(ms) = secs.checked_mul(1_000) else {
        return (i64::MAX, RetryAfterDiagnostic::OverflowSaturated);
    };
    match i64::try_from(ms) {
        Ok(delta) => (delta, RetryAfterDiagnostic::ValidDelta),
        Err(_) => (i64::MAX, RetryAfterDiagnostic::OverflowSaturated),
    }
}

fn split_imf_fields(text: &str) -> Option<(&str, &str, &str, &str, &str)> {
    let (weekday, rest) = text.split_once(", ")?;
    let parts: Vec<&str> = rest.split(' ').collect();
    let [day, month, year, time, gmt] = parts.as_slice() else {
        return None;
    };
    if *gmt != "GMT" || day.len() != 2 || year.len() != 4 {
        return None;
    }
    Some((weekday, day, month, year, time))
}

fn weekday_for_days(days: i64) -> &'static str {
    let idx = usize::try_from((days + 4).rem_euclid(7)).unwrap_or(0);
    WEEKDAYS[idx]
}

fn checked_unix_ms(days: i64, hms: (u32, u32, u32)) -> Option<i64> {
    let (hour, minute, second) = hms;
    let day_offset = i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second);
    days.checked_mul(86_400)?
        .checked_add(day_offset)?
        .checked_mul(1_000)
}

fn parse_imf_fixdate_ms(text: &str) -> Option<i64> {
    let (weekday, day_s, month_s, year_s, time_s) = split_imf_fields(text)?;
    let day = parse_digits_u32(day_s)?;
    let month = parse_month(month_s)?;
    let year = parse_digits_i64(year_s)?;
    let hms = parse_hms(time_s)?;
    if year < 1970 || !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, u32::from(month), day);
    if weekday != weekday_for_days(days) {
        return None;
    }
    checked_unix_ms(days, hms)
}

fn parse_digits_u32(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut val = 0_u32;
    for b in text.bytes() {
        val = val.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(val)
}

fn parse_digits_i64(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut val = 0_i64;
    for b in text.bytes() {
        val = val.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    Some(val)
}

fn parse_hms(time: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = time.split(':').collect();
    let [hs, ms, ss] = parts.as_slice() else {
        return None;
    };
    let (h, m, s) = (
        parse_two_digits(hs)?,
        parse_two_digits(ms)?,
        parse_two_digits(ss)?,
    );
    (h <= 23 && m <= 59 && s <= 59).then_some((h, m, s))
}

fn parse_two_digits(text: &str) -> Option<u32> {
    (text.len() == 2).then(|| parse_digits_u32(text)).flatten()
}

fn parse_month(abbr: &str) -> Option<u8> {
    MONTHS
        .iter()
        .find(|(name, _)| *name == abbr)
        .map(|(_, m)| *m)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u8) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-date to Unix epoch day conversion.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * i64::from(mp) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
