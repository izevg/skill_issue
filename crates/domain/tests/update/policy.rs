use std::path::Path;

use skill_issue_domain::update::{
    Decision, Policy, RETRY_INTERVAL_MS, UpdateInvocationMode, UpdateState, Version, VersionError,
    decide, decide_with_state, managed_by,
};

fn background_after_failure(elapsed_ms: u64) -> Result<Decision, VersionError> {
    let current = Version::parse("0.1.0")?;
    let latest = Version::parse("0.2.0")?;
    let mut state = UpdateState::default();
    state.record_failure(1_000, "offline");
    Ok(decide_with_state(
        &current,
        &latest,
        Policy::default(),
        UpdateInvocationMode::Background,
        &state,
        1_000 + elapsed_ms,
    ))
}

#[test]
fn no_update_env_disables_manual_update_mode() -> Result<(), VersionError> {
    // Arrange
    let policy = Policy {
        check: true,
        auto: true,
        no_update_env: true,
    };
    let current = Version::parse("0.1.0")?;
    let latest = Version::parse("0.2.0")?;

    // Act
    let decision = decide(
        &current,
        &latest,
        policy,
        UpdateInvocationMode::ManualUpdate,
    );

    // Assert
    assert_eq!(decision, Decision::Disabled);
    Ok(())
}

#[test]
fn manual_update_bypasses_auto_false_and_throttle() -> Result<(), VersionError> {
    // Arrange
    let policy = Policy {
        check: true,
        auto: false,
        no_update_env: false,
    };
    let current = Version::parse("0.1.0")?;
    let latest = Version::parse("0.2.0")?;
    let mut state = UpdateState::default();
    state.record_checked(1_000, &current);

    // Act
    let decision = decide_with_state(
        &current,
        &latest,
        policy,
        UpdateInvocationMode::ManualUpdate,
        &state,
        1_001,
    );

    // Assert
    assert_eq!(decision, Decision::Install);
    Ok(())
}

#[test]
fn background_mode_is_throttled_before_one_hour_retry_window() -> Result<(), VersionError> {
    // Arrange / Act
    let before = background_after_failure(RETRY_INTERVAL_MS - 1)?;

    // Assert
    assert_eq!(before, Decision::Throttled);
    Ok(())
}

#[test]
fn background_mode_retries_at_exact_one_hour_boundary() -> Result<(), VersionError> {
    // Arrange / Act
    let at_boundary = background_after_failure(RETRY_INTERVAL_MS)?;

    // Assert
    assert_eq!(at_boundary, Decision::Install);
    Ok(())
}

#[test]
fn dev_build_never_self_updates() -> Result<(), VersionError> {
    // Arrange
    let dev = Version::parse("0.0.0")?;
    let latest = Version::parse("9.9.9")?;

    // Act
    let decision = decide(
        &dev,
        &latest,
        Policy::default(),
        UpdateInvocationMode::ManualUpdate,
    );

    // Assert
    assert_eq!(decision, Decision::DevBuild);
    Ok(())
}

#[test]
fn cargo_managed_path_is_detected() {
    // Arrange
    let path = Path::new("/home/u/.cargo/bin/skill-issue");

    // Act
    let owner = managed_by(path);

    // Assert
    assert_eq!(owner, Some("Cargo"));
}
