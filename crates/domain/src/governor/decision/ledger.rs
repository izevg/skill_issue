//! Durable single-use permit ledger and authenticated operation scopes (`THM-GOV-01`).

use super::config::InvocationConfig;

/// Rolling endpoint rate-limit window duration (60 seconds in milliseconds).
pub const MINUTE_WINDOW_MS: u64 = 60_000;

/// Authenticated caller scope accounting for physical POST permits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationScope {
    /// Bound push hook turn.
    PromptTurn {
        /// Verified session identifier.
        session_id: String,
        /// Turn sequence number.
        turn_seq: u64,
    },
    /// Bound pull search with optional originating turn.
    BoundSearch {
        /// Verified session identifier.
        session_id: String,
        /// Operation ID when not tied to a turn.
        operation_id: String,
        /// Optional verified originating turn sequence.
        turn_seq: Option<u64>,
    },
    /// Unbound pull search (no session invented).
    UnboundSearch {
        /// Operation identifier.
        operation_id: String,
    },
    /// Explicit synthetic `doctor` probe (fixed 1-POST cap).
    DoctorProbe {
        /// Probe operation identifier.
        operation_id: String,
    },
    /// Online parity/eval run sharing session/minute caps.
    OnlineEval {
        /// Run identifier.
        run_id: String,
        /// Case identifier.
        case_id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AggregateScope<'a> {
    Session(&'a str),
    EvalRun(&'a str),
}

impl OperationScope {
    fn aggregate_scope(&self) -> Option<AggregateScope<'_>> {
        match self {
            Self::PromptTurn { session_id, .. } | Self::BoundSearch { session_id, .. } => {
                Some(AggregateScope::Session(session_id))
            }
            Self::OnlineEval { run_id, .. } => Some(AggregateScope::EvalRun(run_id)),
            Self::UnboundSearch { .. } | Self::DoctorProbe { .. } => None,
        }
    }

    fn same_turn_or_op(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::PromptTurn {
                    session_id: s1,
                    turn_seq: t1,
                },
                Self::PromptTurn {
                    session_id: s2,
                    turn_seq: t2,
                },
            ) => s1 == s2 && t1 == t2,
            (
                Self::BoundSearch {
                    session_id: s1,
                    turn_seq: Some(t1),
                    ..
                },
                Self::PromptTurn {
                    session_id: s2,
                    turn_seq: t2,
                },
            )
            | (
                Self::PromptTurn {
                    session_id: s1,
                    turn_seq: t1,
                },
                Self::BoundSearch {
                    session_id: s2,
                    turn_seq: Some(t2),
                    ..
                },
            ) => s1 == s2 && t1 == t2,
            _ => self == other,
        }
    }
}

/// Endpoint authorization state checked BEFORE cache lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationState {
    /// Endpoint is authorized for cache reads and scorer calls.
    Authorized,
    /// Active auth-origin denial blocks both cache lookup and HTTP calls.
    AuthDenied,
}

/// Single-flight owner state for the current turn/operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerState {
    /// No active owner holds the slot.
    Idle,
    /// Another owner is currently in flight.
    InFlight,
}

/// Reason a scorer evaluation was skipped locally without spending a POST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Observation-only event or `pull-only` push.
    ObservationOnly,
    /// Endpoint authentication failed.
    AuthFailed,
    /// Local outbound preflight denied the request.
    PreflightDenied,
    /// Duplicate prompt replay.
    Duplicate,
    /// Empty eligible catalog or shortlist.
    Empty,
    /// Whole-message acknowledgment under stable anchor.
    StableAck,
    /// Identical authorized batch within debounce window.
    Debounced,
    /// At least one finite POST ceiling reached (or lowered cap overage).
    Budget,
    /// Active HTTP 429 `retry_until_ms` backoff.
    RetryAfter,
    /// Circuit breaker denied request.
    BreakerDenied,
    /// Operation deadline expired.
    DeadlineExpired,
    /// Authoritative durable state unavailable (fail-closed against spend).
    DurableUnavailable,
    /// Another owner is currently in flight.
    InFlight,
}

/// Current committed POST counters at admission time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageSnapshot {
    /// Posts consumed in this turn/operation.
    pub turn_or_op: u64,
    /// Posts consumed over the lifetime of this session.
    pub session: u64,
    /// Posts consumed in the rolling 60-second endpoint window.
    pub minute: u64,
}

/// Committed single-use outbound HTTP send permit (`THM-GOV-01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedPermit {
    /// Unique monotonic permit ID.
    pub id: u64,
    /// Authenticated scope charged by this permit.
    pub scope: OperationScope,
    /// Timestamp when the permit was committed.
    pub charged_ms: u64,
    /// True once consumed by an outbound send (never refunded).
    pub consumed: bool,
}

/// Hard-gate request passed to `DebitLedger::grant_permit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRequest {
    /// Authenticated operation scope.
    pub scope: OperationScope,
    /// Sampled monotonic/clamped current timestamp in milliseconds.
    pub now_ms: u64,
    /// Monotone HTTP 429 embargo end timestamp in milliseconds.
    pub retry_until_ms: u64,
    /// Whether the circuit breaker permits a request now.
    pub breaker_allowed: bool,
    /// Inclusive logical operation deadline in milliseconds.
    pub deadline_ms: u64,
    /// Whether authoritative durable `state.db` is readable and writable.
    pub durable_available: bool,
    /// Effective governor configuration.
    pub config: InvocationConfig,
}

/// Pure durable ledger recording every committed single-use permit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebitLedger {
    /// Committed permits in chronological order.
    pub permits: Vec<CommittedPermit>,
    /// Next unique monotonic permit ID (starts at 1).
    pub next_permit_id: u64,
    /// Highest committed clock timestamp preventing backward time drift.
    pub last_clock_ms: u64,
}

impl Default for DebitLedger {
    fn default() -> Self {
        Self::empty()
    }
}

impl DebitLedger {
    /// Empty ledger ready to issue permit 1.
    pub const fn empty() -> Self {
        Self {
            permits: Vec::new(),
            next_permit_id: 1,
            last_clock_ms: 0,
        }
    }

    /// Computes live usage counters for `scope` at `now_ms`.
    pub fn usage_at(&self, scope: &OperationScope, now_ms: u64) -> UsageSnapshot {
        let turn_or_op = u64::try_from(
            self.permits
                .iter()
                .filter(|p| p.scope.same_turn_or_op(scope))
                .count(),
        )
        .unwrap_or(u64::MAX);
        let session = match scope.aggregate_scope() {
            Some(sid) => u64::try_from(
                self.permits
                    .iter()
                    .filter(|p| p.scope.aggregate_scope() == Some(sid))
                    .count(),
            )
            .unwrap_or(u64::MAX),
            None => 0,
        };
        let minute = u64::try_from(
            self.permits
                .iter()
                .filter(|p| {
                    p.charged_ms <= now_ms && now_ms < p.charged_ms.saturating_add(MINUTE_WINDOW_MS)
                })
                .count(),
        )
        .unwrap_or(u64::MAX);
        UsageSnapshot {
            turn_or_op,
            session,
            minute,
        }
    }

    fn check_hard_gates(&self, req: &GrantRequest) -> Result<(), SkipReason> {
        if !req.durable_available {
            return Err(SkipReason::DurableUnavailable);
        }
        if !req.breaker_allowed {
            return Err(SkipReason::BreakerDenied);
        }
        if req.now_ms < self.last_clock_ms || req.now_ms < req.retry_until_ms {
            return Err(SkipReason::RetryAfter);
        }
        if req.now_ms > req.deadline_ms {
            return Err(SkipReason::DeadlineExpired);
        }
        Ok(())
    }

    /// Atomically grants a single unique permit within all finite caps (`THM-GOV-01`).
    ///
    /// Exact equality boundaries: `now_ms == retry_until_ms` and `now_ms == deadline_ms`
    /// are both admitted.
    pub fn grant_permit(&self, req: &GrantRequest) -> Result<(Self, CommittedPermit), SkipReason> {
        self.check_hard_gates(req)?;
        let used = self.usage_at(&req.scope, req.now_ms);
        let is_probe = matches!(req.scope, OperationScope::DoctorProbe { .. });
        let turn_ok = if is_probe {
            used.turn_or_op < 1
        } else {
            req.config.max_posts_per_turn.allows(used.turn_or_op)
        };
        let session_ok = req.scope.aggregate_scope().is_none()
            || req.config.max_posts_per_session.allows(used.session);
        let minute_ok = req.config.max_posts_per_minute.allows(used.minute);
        if !turn_ok || !session_ok || !minute_ok {
            return Err(SkipReason::Budget);
        }
        let permit = CommittedPermit {
            id: self.next_permit_id,
            scope: req.scope.clone(),
            charged_ms: req.now_ms,
            consumed: false,
        };
        let mut permits = self.permits.clone();
        permits.push(permit.clone());
        let next_id = self
            .next_permit_id
            .checked_add(1)
            .ok_or(SkipReason::Budget)?;
        Ok((
            Self {
                permits,
                next_permit_id: next_id,
                last_clock_ms: req.now_ms,
            },
            permit,
        ))
    }

    /// Consumes a previously granted unconsumed permit once; rejects double-spend.
    pub fn consume_permit(&self, permit_id: u64) -> Option<(Self, CommittedPermit)> {
        let pos = self
            .permits
            .iter()
            .position(|p| p.id == permit_id && !p.consumed)?;
        let mut permits = self.permits.clone();
        permits[pos].consumed = true;
        let spent = permits[pos].clone();
        Some((
            Self {
                permits,
                next_permit_id: self.next_permit_id,
                last_clock_ms: self.last_clock_ms,
            },
            spent,
        ))
    }
}
