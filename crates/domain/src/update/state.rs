//! Updater throttle state and one-time session-start notice FSM.

use std::fmt;

use super::Version;

/// Check interval after a successful release lookup (24 hours in milliseconds).
pub const CHECK_INTERVAL_MS: u64 = 86_400_000;
/// Retry interval after a failed release lookup (1 hour in milliseconds).
pub const RETRY_INTERVAL_MS: u64 = 3_600_000;
/// Consecutive failure count required before emitting a user-visible failure notice.
pub const FAILURES_BEFORE_NOTICE: u32 = 3;

/// One-time user notice emitted on the next session start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Binary was replaced with a newer version.
    Updated {
        /// Previous running version.
        from: String,
        /// Newly installed version.
        to: String,
    },
    /// Newer release is available while automatic install is disabled.
    Available {
        /// Newer available version.
        version: String,
    },
    /// Updating failed persistently or is blocked on this host.
    Failed {
        /// One-line English explanation.
        reason: String,
    },
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Updated { from, to } => {
                write!(
                    f,
                    "updated skill-issue from {from} to {to}; new sessions use it"
                )
            }
            Self::Available { version } => {
                write!(
                    f,
                    "skill-issue {version} is available; run `skill-issue update` to install it"
                )
            }
            Self::Failed { reason } => write!(f, "cannot update: {reason}"),
        }
    }
}

/// Persisted updater throttle and notice state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateState {
    /// Timestamp of the last check in milliseconds since Unix epoch.
    pub checked_at_ms: Option<u64>,
    /// True when the last check reached the release endpoint successfully.
    pub last_ok: bool,
    /// Latest stable version observed.
    pub latest: Option<String>,
    /// Last recorded error string.
    pub error: Option<String>,
    /// Consecutive failing checks.
    pub failures: u32,
    /// Version already announced once.
    pub announced: Option<String>,
    /// Pending one-time notice awaiting display.
    pub pending: Option<Event>,
}

impl UpdateState {
    /// Returns true when a background update check is due at `now_ms`.
    pub fn due(&self, now_ms: u64) -> bool {
        let Some(at) = self.checked_at_ms else {
            return true;
        };
        if now_ms < at {
            return true;
        }
        let wait = if self.last_ok {
            CHECK_INTERVAL_MS
        } else {
            RETRY_INTERVAL_MS
        };
        now_ms - at >= wait
    }

    /// Records a successful release check.
    pub fn record_checked(&mut self, now_ms: u64, latest: &Version) {
        self.checked_at_ms = Some(now_ms);
        self.last_ok = true;
        self.latest = Some(latest.to_string());
        self.error = None;
        self.failures = 0;
    }

    /// Records a transient failure, surfacing a notice strictly on the third in a row.
    pub fn record_failure(&mut self, now_ms: u64, reason: &str) {
        self.checked_at_ms = Some(now_ms);
        self.last_ok = false;
        self.error = Some(reason.to_string());
        self.failures = self.failures.saturating_add(1);
        if self.failures == FAILURES_BEFORE_NOTICE {
            self.pending = Some(Event::Failed {
                reason: format!("{reason} ({} checks in a row failed)", self.failures),
            });
        }
    }

    /// Records a permanent block (e.g., non-writable install dir) announced once per version.
    pub fn record_blocked(&mut self, now_ms: u64, version: &Version, reason: &str) {
        self.record_checked(now_ms, version);
        self.error = Some(reason.to_string());
        self.announce(
            version,
            Event::Failed {
                reason: reason.to_string(),
            },
        );
    }

    /// Announces an available version once when auto-update is off.
    pub fn record_available(&mut self, version: &Version) {
        self.announce(
            version,
            Event::Available {
                version: version.to_string(),
            },
        );
    }

    /// Records a completed binary replacement and resets announcement tracking.
    pub fn record_updated(&mut self, from: &Version, to: &Version) {
        self.latest = Some(to.to_string());
        self.error = None;
        self.announced = None;
        self.pending = Some(Event::Updated {
            from: from.to_string(),
            to: to.to_string(),
        });
    }

    /// Consumes and clears the pending one-time event.
    pub fn take_pending(&mut self) -> Option<Event> {
        self.pending.take()
    }

    fn announce(&mut self, version: &Version, event: Event) {
        let text = version.to_string();
        if self.announced.as_deref() != Some(text.as_str()) {
            self.announced = Some(text);
            self.pending = Some(event);
        }
    }
}
