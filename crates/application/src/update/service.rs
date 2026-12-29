//! Self-update service composing `skill_issue_domain::update` policy and verification.

use std::path::Path;

use skill_issue_domain::update::{
    Decision, Policy, UpdateInvocationMode, Version, checksum_of, decide, managed_by,
    should_check_now,
};

use crate::ApplicationError;
use crate::ports::{ClockPort, ConfigPort, UpdateInstallRequest, UpdatePort};

/// Injected ports required by `run_update`.
pub struct UpdateDeps<'a> {
    /// Centralized config provider supplying `[update]` switches and env opt-out.
    pub config: &'a dyn ConfigPort,
    /// Platform updater port (state persistence, GitHub fetch, SHA-256, smoke check, install).
    pub update: &'a dyn UpdatePort,
    /// Clock source.
    pub clock: &'a dyn ClockPort,
}

/// Outcome returned by `run_update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// Disabled by `SKILL_ISSUE_NO_UPDATE=1` or `[update] check = false`.
    Disabled,
    /// Background check skipped because throttle interval has not elapsed.
    Throttled,
    /// Refused because running version is `0.0.0`.
    DevBuild,
    /// Refused because executable is owned by a package manager.
    ManagedByPackageManager(&'static str),
    /// Already on the latest stable release.
    UpToDate(Version),
    /// Newer release is available (check mode or `[update] auto = false`).
    Available {
        /// Currently running version.
        current: Version,
        /// Latest available stable version.
        latest: Version,
    },
    /// Newer release downloaded, checksum-verified, smoke-checked, and installed.
    Updated {
        /// Previous running version.
        from: Version,
        /// Newly installed version.
        to: Version,
    },
}

fn verify_and_install(
    deps: &UpdateDeps<'_>,
    current: Version,
    latest: Version,
) -> Result<UpdateOutcome, ApplicationError> {
    let target = deps
        .update
        .current_target()
        .ok_or_else(|| ApplicationError::UpdateFailed("unsupported release target".into()))?;
    let asset_name = target.archive_name(&latest);
    let sums = deps.update.fetch_checksums(&latest)?;
    let expected_sha256 = checksum_of(&sums, &asset_name).ok_or_else(|| {
        ApplicationError::UpdateFailed(format!(
            "missing or invalid SHA256SUMS entry for {asset_name}"
        ))
    })?;
    let archive_bytes = deps.update.fetch_archive(&latest, target)?;
    let actual_sha256 = deps.update.sha256_hex(&archive_bytes);
    if actual_sha256 != expected_sha256 {
        return Err(ApplicationError::UpdateFailed(format!(
            "SHA-256 mismatch for {asset_name}"
        )));
    }
    deps.update
        .install_verified_archive(&UpdateInstallRequest {
            current_version: current,
            new_version: latest,
            target,
            archive_bytes,
            expected_sha256,
        })?;
    Ok(UpdateOutcome::Updated {
        from: current,
        to: latest,
    })
}

fn record_and_return_failure(
    deps: &UpdateDeps<'_>,
    state: &mut skill_issue_domain::update::UpdateState,
    now_ms: u64,
    err: ApplicationError,
) -> Result<UpdateOutcome, ApplicationError> {
    state.record_failure(now_ms, &err.to_string());
    deps.update.save_update_state(state)?;
    Err(err)
}

fn apply_update_decision(
    deps: &UpdateDeps<'_>,
    state: &mut skill_issue_domain::update::UpdateState,
    decision: Decision,
    current: Version,
    latest: Version,
    now_ms: u64,
) -> Result<UpdateOutcome, ApplicationError> {
    match decision {
        Decision::Disabled => Ok(UpdateOutcome::Disabled),
        Decision::Throttled => Ok(UpdateOutcome::Throttled),
        Decision::DevBuild => Ok(UpdateOutcome::DevBuild),
        Decision::UpToDate => {
            deps.update.save_update_state(state)?;
            Ok(UpdateOutcome::UpToDate(current))
        }
        Decision::Notify => {
            state.record_available(&latest);
            deps.update.save_update_state(state)?;
            Ok(UpdateOutcome::Available { current, latest })
        }
        Decision::Install => match verify_and_install(deps, current, latest) {
            Ok(outcome) => {
                state.record_updated(&current, &latest);
                deps.update.save_update_state(state)?;
                Ok(outcome)
            }
            Err(err) => record_and_return_failure(deps, state, now_ms, err),
        },
    }
}

/// Runs self-update honoring global opt-out, mode throttle rules, dev/package-manager guards,
/// and strict `SHA256SUMS` verification before replacement.
pub fn run_update(
    deps: &UpdateDeps<'_>,
    mode: UpdateInvocationMode,
) -> Result<UpdateOutcome, ApplicationError> {
    let cfg = deps.config.load_global_config()?;
    let policy = Policy {
        check: cfg.update_check,
        auto: cfg.update_auto,
        no_update_env: cfg.no_update_env,
    };
    if policy.no_update_env || !policy.check {
        return Ok(UpdateOutcome::Disabled);
    }
    let current = deps.update.current_version();
    if current.is_dev() {
        return Ok(UpdateOutcome::DevBuild);
    }
    if let Some(manager) = managed_by(Path::new(&deps.update.executable_path())) {
        return Ok(UpdateOutcome::ManagedByPackageManager(manager));
    }
    let mut state = deps.update.load_update_state()?;
    let now_ms = deps.clock.now_ms();
    if !should_check_now(policy, mode, &state, now_ms) {
        return Ok(UpdateOutcome::Throttled);
    }
    let latest = match deps.update.fetch_latest_release() {
        Ok(ver) => ver,
        Err(err) => return record_and_return_failure(deps, &mut state, now_ms, err),
    };
    state.record_checked(now_ms, &latest);
    let decision = decide(&current, &latest, policy, mode);
    apply_update_decision(deps, &mut state, decision, current, latest, now_ms)
}
