//! Lock-scoped self-update service composing `skill_issue_domain::update` policy and smoke checks.

use std::path::Path;

use skill_issue_domain::update::{
    Decision, Policy, Target, UpdateInvocationMode, UpdateState, Version, checksum_of, decide,
    managed_by, should_check_now,
};

use crate::ApplicationError;
use crate::ports::{
    ClockPort, ConfigPort, SmokeCheckRequest, UpdateInstallRequest, UpdateLockedOps, UpdatePort,
};

/// Injected ports required by `run_update`.
pub struct UpdateDeps<'a> {
    /// Centralized config provider supplying `[update]` switches and env opt-out.
    pub config: &'a dyn ConfigPort,
    /// Platform updater port enforcing lock-scoped state/fetch/smoke/install access.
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

fn verify_smoke_and_install(
    ops: &mut dyn UpdateLockedOps,
    target: Target,
    current: Version,
    latest: Version,
) -> Result<UpdateOutcome, ApplicationError> {
    let asset_name = target.archive_name(&latest);
    let sums = ops.fetch_checksums(&latest)?;
    let expected_sha256 = checksum_of(&sums, &asset_name).ok_or_else(|| {
        ApplicationError::UpdateFailed(format!(
            "missing or invalid SHA256SUMS entry for {asset_name}"
        ))
    })?;
    let archive_bytes = ops.fetch_archive(&latest, target)?;
    if ops.sha256_hex(&archive_bytes) != expected_sha256 {
        return Err(ApplicationError::UpdateFailed(format!(
            "SHA-256 mismatch for {asset_name}"
        )));
    }
    let observed_ver = ops.smoke_check_archive(&SmokeCheckRequest {
        expected_version: latest,
        target,
        archive_bytes: archive_bytes.clone(),
    })?;
    if observed_ver != latest {
        return Err(ApplicationError::UpdateFailed(format!(
            "smoke check returned {observed_ver}, expected {latest}"
        )));
    }
    ops.replace_verified_binary(&UpdateInstallRequest {
        current_version: current,
        new_version: latest,
        target,
        archive_bytes,
        expected_sha256,
        smoke_checked_version: observed_ver,
    })?;
    Ok(UpdateOutcome::Updated {
        from: current,
        to: latest,
    })
}

fn record_failure(
    ops: &mut dyn UpdateLockedOps,
    state: &mut UpdateState,
    now_ms: u64,
    err: ApplicationError,
) -> Result<UpdateOutcome, ApplicationError> {
    state.record_failure(now_ms, &err.to_string());
    ops.save_update_state(state)?;
    Err(err)
}

fn execute_install_decision(
    ops: &mut dyn UpdateLockedOps,
    state: &mut UpdateState,
    target: Option<Target>,
    versions: (Version, Version),
    now_ms: u64,
) -> Result<UpdateOutcome, ApplicationError> {
    let (current, latest) = versions;
    let Some(tgt) = target else {
        return record_failure(
            ops,
            state,
            now_ms,
            ApplicationError::UpdateFailed("unsupported release target".into()),
        );
    };
    match verify_smoke_and_install(ops, tgt, current, latest) {
        Ok(outcome) => {
            state.record_updated(&current, &latest);
            ops.save_update_state(state)?;
            Ok(outcome)
        }
        Err(err) => record_failure(ops, state, now_ms, err),
    }
}

fn apply_decision(
    ops: &mut dyn UpdateLockedOps,
    state: &mut UpdateState,
    target: Option<Target>,
    decision: Decision,
    versions: (Version, Version),
    now_ms: u64,
) -> Result<UpdateOutcome, ApplicationError> {
    let (current, latest) = versions;
    match decision {
        Decision::Disabled => Ok(UpdateOutcome::Disabled),
        Decision::Throttled => Ok(UpdateOutcome::Throttled),
        Decision::DevBuild => Ok(UpdateOutcome::DevBuild),
        Decision::UpToDate => {
            ops.save_update_state(state)?;
            Ok(UpdateOutcome::UpToDate(current))
        }
        Decision::Notify => {
            state.record_available(&latest);
            ops.save_update_state(state)?;
            Ok(UpdateOutcome::Available { current, latest })
        }
        Decision::Install => execute_install_decision(ops, state, target, versions, now_ms),
    }
}

fn check_early_update_exit(
    policy: Policy,
    current: Version,
    exe_path: &str,
) -> Option<UpdateOutcome> {
    if policy.no_update_env || !policy.check {
        return Some(UpdateOutcome::Disabled);
    }
    if current.is_dev() {
        return Some(UpdateOutcome::DevBuild);
    }
    managed_by(Path::new(exe_path)).map(UpdateOutcome::ManagedByPackageManager)
}

/// Runs self-update under the exclusive updater lock spanning state load, check, smoke check,
/// replacement, and state save.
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
    let current = deps.update.current_version();
    if let Some(early) = check_early_update_exit(policy, current, &deps.update.executable_path()) {
        return Ok(early);
    }
    let target = deps.update.current_target();
    let now_ms = deps.clock.now_ms();
    let mut outcome: Option<UpdateOutcome> = None;
    deps.update.with_update_lock(&mut |ops| {
        let mut state = ops.load_update_state()?;
        if !should_check_now(policy, mode, &state, now_ms) {
            outcome = Some(UpdateOutcome::Throttled);
            return Ok(());
        }
        let latest = match ops.fetch_latest_release() {
            Ok(ver) => ver,
            Err(err) => return record_failure(ops, &mut state, now_ms, err).map(|_| ()),
        };
        state.record_checked(now_ms, &latest);
        let decision = decide(&current, &latest, policy, mode);
        let out = apply_decision(ops, &mut state, target, decision, (current, latest), now_ms)?;
        outcome = Some(out);
        Ok(())
    })?;
    outcome
        .ok_or_else(|| ApplicationError::UpdateFailed("updater lock exited without outcome".into()))
}
