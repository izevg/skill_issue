//! Self-update domain rules for `izevg/skill_issue`.
//!
//! Policy:
//! - Precedence: `SKILL_ISSUE_NO_UPDATE` > `[update] check` > invocation mode > `[update] auto`.
//! - Global opt-out (`no_update_env` or `check = false`) disables ALL modes including manual.
//! - `ManualCheck` and `ManualUpdate` bypass the 24h/1h throttle.
//! - `ManualUpdate` bypasses `[update] auto = false`.
//! - Development builds (`0.0.0`) never self-update.
//! - Only strictly newer stable `X.Y.Z` versions are candidates (no prereleases).
//! - Package-manager-owned binaries (Cargo, Homebrew, mise, Nix) are left alone.

pub mod state;
pub mod target;
pub mod version;

use std::path::Path;

pub use state::{CHECK_INTERVAL_MS, Event, FAILURES_BEFORE_NOTICE, RETRY_INTERVAL_MS, UpdateState};
pub use target::{ArchiveKind, CHECKSUMS_ASSET, Target, checksum_of};
pub use version::{Version, VersionError};

/// Fixed canonical GitHub repository for official releases.
pub const REPOSITORY: &str = "izevg/skill_issue";

/// How the updater was invoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateInvocationMode {
    /// Explicit operator check (`skill-issue update --check`). Bypasses throttle, never installs.
    ManualCheck,
    /// Explicit operator install (`skill-issue update`). Bypasses throttle and `auto = false`.
    ManualUpdate,
    /// Automatic background check. Honors throttle and `[update] auto`.
    Background,
}

/// Global updater policy switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Global `[update] check` switch.
    pub check: bool,
    /// Global `[update] auto` switch.
    pub auto: bool,
    /// Whether `SKILL_ISSUE_NO_UPDATE` environment override is active.
    pub no_update_env: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            check: true,
            auto: true,
            no_update_env: false,
        }
    }
}

/// Action to take after comparing running and latest versions under `Policy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Suppressed by `SKILL_ISSUE_NO_UPDATE` or `[update] check = false`.
    Disabled,
    /// Background check skipped because the 24h/1h throttle interval has not elapsed.
    Throttled,
    /// Running version is `0.0.0`.
    DevBuild,
    /// Latest release is not strictly greater than current.
    UpToDate,
    /// Newer release found, notify only.
    Notify,
    /// Newer release found, install.
    Install,
}

/// Returns whether a release lookup should run for `mode` given `policy`, `state`, and `now_ms`.
pub fn should_check_now(
    policy: Policy,
    mode: UpdateInvocationMode,
    state: &UpdateState,
    now_ms: u64,
) -> bool {
    if policy.no_update_env || !policy.check {
        return false;
    }
    match mode {
        UpdateInvocationMode::ManualCheck | UpdateInvocationMode::ManualUpdate => true,
        UpdateInvocationMode::Background => state.due(now_ms),
    }
}

/// Evaluates updater precedence: `SKILL_ISSUE_NO_UPDATE` > `check` > `mode` > `auto`.
pub fn decide(
    current: &Version,
    latest: &Version,
    policy: Policy,
    mode: UpdateInvocationMode,
) -> Decision {
    if policy.no_update_env || !policy.check {
        return Decision::Disabled;
    }
    if current.is_dev() {
        return Decision::DevBuild;
    }
    if latest <= current {
        return Decision::UpToDate;
    }
    match mode {
        UpdateInvocationMode::ManualUpdate => Decision::Install,
        UpdateInvocationMode::ManualCheck => Decision::Notify,
        UpdateInvocationMode::Background if policy.auto => Decision::Install,
        UpdateInvocationMode::Background => Decision::Notify,
    }
}

/// Full decision combining global opt-out, throttle check, and version comparison.
pub fn decide_with_state(
    current: &Version,
    latest: &Version,
    policy: Policy,
    mode: UpdateInvocationMode,
    state: &UpdateState,
    now_ms: u64,
) -> Decision {
    if policy.no_update_env || !policy.check {
        return Decision::Disabled;
    }
    if !should_check_now(policy, mode, state, now_ms) {
        return Decision::Throttled;
    }
    decide(current, latest, policy, mode)
}

/// Identifies the package manager owning `exe`, if its path indicates one.
pub fn managed_by(exe: &Path) -> Option<&'static str> {
    let parts: Vec<String> = exe
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    let has = |name: &str| parts.iter().any(|p| p == name);
    let adjacent = |a: &str, b: &str| parts.windows(2).any(|w| w[0] == a && w[1] == b);
    if adjacent(".cargo", "bin") {
        Some("Cargo")
    } else if has("cellar") || has("homebrew") || has("linuxbrew") {
        Some("Homebrew")
    } else if (has("mise") && has("installs")) || adjacent("mise", "shims") {
        Some("mise")
    } else if adjacent("nix", "store") {
        Some("Nix")
    } else {
        None
    }
}
