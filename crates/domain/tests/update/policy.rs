use std::path::Path;

use skill_issue_domain::update::{
    Decision, Policy, RETRY_INTERVAL_MS, UpdateInvocationMode, UpdateState, Version, VersionError,
    decide, decide_with_state, managed_by, should_check_now,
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

#[test]
fn either_global_opt_out_prevents_release_lookup() {
    // Arrange
    let state = UpdateState::default();
    let policies = [
        Policy {
            check: false,
            ..Policy::default()
        },
        Policy {
            no_update_env: true,
            ..Policy::default()
        },
    ];

    // Act
    let lookup = policies
        .map(|policy| should_check_now(policy, UpdateInvocationMode::ManualCheck, &state, 0));

    // Assert
    assert_eq!(lookup, [false, false]);
}

#[test]
fn stateful_decision_prioritizes_global_opt_out_over_throttle() -> Result<(), VersionError> {
    // Arrange
    let current = Version::parse("1.2.0")?;
    let latest = Version::parse("1.3.0")?;
    let state = UpdateState {
        checked_at_ms: Some(10),
        last_ok: true,
        ..UpdateState::default()
    };
    let policy = Policy {
        no_update_env: true,
        ..Policy::default()
    };

    // Act
    let decision = decide_with_state(
        &current,
        &latest,
        policy,
        UpdateInvocationMode::Background,
        &state,
        20,
    );

    // Assert
    assert_eq!(decision, Decision::Disabled);
    Ok(())
}

#[test]
fn background_check_with_auto_disabled_notifies_of_new_release() -> Result<(), VersionError> {
    // Arrange
    let current = Version::parse("1.2.0")?;
    let latest = Version::parse("1.3.0")?;
    let policy = Policy {
        auto: false,
        ..Policy::default()
    };

    // Act
    let decision = decide(&current, &latest, policy, UpdateInvocationMode::Background);

    // Assert
    assert_eq!(decision, Decision::Notify);
    Ok(())
}

#[test]
fn package_ownership_requires_the_manager_specific_path_signature() {
    // Arrange
    let cases = [
        ("/.cargo/lib/skill-issue", None),
        ("/local/bin/skill-issue", None),
        (
            "/usr/local/Cellar/skill-issue/bin/skill-issue",
            Some("Homebrew"),
        ),
        ("/opt/homebrew/bin/skill-issue", Some("Homebrew")),
        ("/home/linuxbrew/bin/skill-issue", Some("Homebrew")),
        (
            "/local/mise/installs/skill-issue/bin/skill-issue",
            Some("mise"),
        ),
        ("/local/mise/shims/skill-issue", Some("mise")),
        ("/local/mise/bin/skill-issue", None),
        ("/local/installs/skill-issue", None),
    ];

    // Act
    let owners = cases.map(|(path, _)| managed_by(Path::new(path)));

    // Assert
    assert_eq!(owners, cases.map(|(_, expected)| expected));
}
