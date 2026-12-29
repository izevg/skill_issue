//! Self-update domain rules for `izevg/skill_issue`.
//!
//! Mirrors Hookah's pure updater policy:
//! - Development builds (`0.0.0`) never self-update.
//! - Only strictly newer stable `X.Y.Z` versions are candidates (no prereleases).
//! - Package-manager-owned binaries (Cargo, Homebrew, mise, Nix) are left alone.
//! - Precedence: `SKILL_ISSUE_NO_UPDATE` > `[update] check` > `[update] auto`.

pub mod state;
pub mod target;
pub mod version;

use std::path::Path;

pub use state::{CHECK_INTERVAL_MS, Event, FAILURES_BEFORE_NOTICE, RETRY_INTERVAL_MS, UpdateState};
pub use target::{ArchiveKind, CHECKSUMS_ASSET, Target, checksum_of};
pub use version::{Version, VersionError};

/// Fixed canonical GitHub repository for official releases.
pub const REPOSITORY: &str = "izevg/skill_issue";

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
    /// Running version is `0.0.0`.
    DevBuild,
    /// Latest release is not strictly greater than current.
    UpToDate,
    /// Newer release found, notify only (`[update] auto = false`).
    Notify,
    /// Newer release found, install automatically.
    Install,
}

/// Evaluates updater precedence: `SKILL_ISSUE_NO_UPDATE` > `check` > `auto`.
pub fn decide(current: &Version, latest: &Version, policy: Policy) -> Decision {
    if policy.no_update_env || !policy.check {
        Decision::Disabled
    } else if current.is_dev() {
        Decision::DevBuild
    } else if latest <= current {
        Decision::UpToDate
    } else if policy.auto {
        Decision::Install
    } else {
        Decision::Notify
    }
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
