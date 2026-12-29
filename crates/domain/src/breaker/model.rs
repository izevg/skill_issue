//! Data types and invariants for the atomic-lease circuit breaker.

use crate::DomainError;

/// Active half-open probe lease fenced by owner and monotonic epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeLease {
    /// Unique probe owner identifier (e.g., PID/UUID token).
    pub owner: String,
    /// Monotonic fence epoch captured at lease claim.
    pub epoch: u64,
    /// Inclusive lease expiration timestamp in milliseconds.
    pub lease_until_ms: i64,
}

/// Circuit breaker operational mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakerMode {
    /// Normal traffic admitted; failures counted toward threshold.
    Closed,
    /// Requests blocked until `opened_at_ms + cooldown_ms`.
    Open,
    /// Single leased probe owner admitted until `lease_until_ms`.
    HalfOpen(ProbeLease),
}

/// Origin classification persisted when the breaker trips open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TripOrigin {
    /// Network, timeout, or transient HTTP failure origin.
    Transport,
    /// Authentication/authorization failure origin (401/403).
    Auth,
}

/// Exhaustive upstream failure taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    /// DNS/TCP/TLS transport error.
    Transport,
    /// Connect or read timeout.
    Timeout,
    /// HTTP 5xx (or 408) transient error.
    Http5xx,
    /// Invalid response JSON/UTF-8 shape (non-tripping).
    Parse,
    /// HTTP 429 rate-limit response (tripping + monotone `retry_until_ms`).
    Http429,
    /// HTTP 401/403 auth failure (trips immediately).
    Auth,
}

impl FailureClass {
    /// Maps a tripping failure to its breaker origin; `None` means non-tripping.
    pub fn trip_origin(self) -> Option<TripOrigin> {
        match self {
            Self::Transport | Self::Timeout | Self::Http5xx | Self::Http429 => {
                Some(TripOrigin::Transport)
            }
            Self::Auth => Some(TripOrigin::Auth),
            Self::Parse => None,
        }
    }
}

/// Distinct fenced completion outcomes matching `THM-CB-03`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionOutcome {
    /// Valid logical batch succeeded.
    Success,
    /// DNS/TCP/TLS transport error.
    Transport,
    /// Connect or read timeout.
    Timeout,
    /// HTTP 5xx / 408 transient failure.
    Http5xx,
    /// Non-tripping parse/shape/unsupported-exhausted outcome.
    Parse,
    /// HTTP 429 rate-limit response with optional parsed `Retry-After` delta.
    Http429 {
        /// Optional parsed delta in milliseconds.
        retry_after_ms: Option<i64>,
    },
    /// HTTP 401/403 authentication failure.
    Auth,
    /// HTTP redirect received. Release the probe without following the redirect.
    Http3xx,
    /// Local privacy/transport policy denial (releases `HalfOpen` back to `Open` with prior origin).
    LocalPolicyDenied,
}

/// Explicit diagnostic emitted when parsing an HTTP `Retry-After` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryAfterDiagnostic {
    /// Valid integer delta-seconds header parsed.
    ValidDelta,
    /// Valid RFC 7231 IMF-fixdate HTTP-date in the future parsed.
    ValidHttpDate,
    /// Header was missing, malformed, negative, or in the past; fell back to cooldown.
    MalformedFallbackCooldown,
    /// Numeric delta overflowed integer range and was saturated conservatively.
    OverflowSaturated,
}

/// Validated circuit breaker tuning parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreakerParams {
    /// Consecutive tripping failures required to open from `Closed` (`>= 1`).
    pub failure_threshold: u32,
    /// Cooldown duration in milliseconds while `Open` (`> 0`).
    pub cooldown_ms: i64,
    /// Probe lease duration in milliseconds while `HalfOpen` (`> 0`).
    pub probe_lease_ms: i64,
}

impl BreakerParams {
    /// Constructs validated parameters enforcing threshold/cooldown/lease positivity.
    pub fn new(
        failure_threshold: u32,
        cooldown_ms: i64,
        probe_lease_ms: i64,
    ) -> Result<Self, DomainError> {
        if failure_threshold < 1 {
            return Err(DomainError::InvalidBreakerParams(
                "failure_threshold must be >= 1",
            ));
        }
        if cooldown_ms <= 0 {
            return Err(DomainError::InvalidBreakerParams("cooldown_ms must be > 0"));
        }
        if probe_lease_ms <= 0 {
            return Err(DomainError::InvalidBreakerParams(
                "probe_lease_ms must be > 0",
            ));
        }
        Ok(Self {
            failure_threshold,
            cooldown_ms,
            probe_lease_ms,
        })
    }
}

impl Default for BreakerParams {
    fn default() -> Self {
        Self {
            failure_threshold: 1,
            cooldown_ms: 60_000,
            probe_lease_ms: 10_000,
        }
    }
}

/// Persisted circuit breaker state with separate monotone `retry_until_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakerState {
    /// Current breaker mode.
    pub mode: BreakerMode,
    /// Monotonic fence epoch incremented on open, claim, and completion.
    pub epoch: u64,
    /// Consecutive tripping failure count.
    pub consecutive_failures: u32,
    /// Timestamp when the breaker last entered `Open`.
    pub opened_at_ms: Option<i64>,
    /// Absolute timestamp until which `Open` cooldown lasts.
    pub open_until_ms: i64,
    /// Separate monotone HTTP 429 embargo timestamp.
    pub retry_until_ms: i64,
    /// Origin of the latest trip while `Open` or `HalfOpen`.
    pub trip_origin: Option<TripOrigin>,
}

impl BreakerState {
    /// Initial healthy closed breaker state at epoch 0.
    pub fn closed() -> Self {
        Self {
            mode: BreakerMode::Closed,
            epoch: 0,
            consecutive_failures: 0,
            opened_at_ms: None,
            open_until_ms: 0,
            retry_until_ms: 0,
            trip_origin: None,
        }
    }
}
