use skill_issue_domain::update::{Event, UpdateState, Version, VersionError};

#[test]
fn clock_rollback_allows_a_check_but_an_identical_timestamp_does_not() {
    // Arrange
    let state = UpdateState {
        checked_at_ms: Some(10),
        last_ok: true,
        ..UpdateState::default()
    };

    // Act
    let due = [9, 10, 11].map(|now| state.due(now));

    // Assert
    assert_eq!(due, [true, false, false]);
}

#[test]
fn successful_check_clears_retry_state() -> Result<(), VersionError> {
    // Arrange
    let latest = Version::parse("1.2.3")?;
    let mut state = UpdateState {
        checked_at_ms: Some(10),
        last_ok: false,
        error: Some("offline".into()),
        failures: 2,
        ..UpdateState::default()
    };

    // Act
    state.record_checked(20, &latest);

    // Assert
    assert_eq!(
        state,
        UpdateState {
            checked_at_ms: Some(20),
            last_ok: true,
            latest: Some("1.2.3".into()),
            ..UpdateState::default()
        }
    );
    Ok(())
}

#[test]
fn failure_notice_is_queued_on_the_third_consecutive_failure_only() {
    // Arrange
    let pending_after_failure = |failures| {
        let mut state = UpdateState {
            failures,
            ..UpdateState::default()
        };
        state.record_failure(20, "offline");
        state.pending
    };

    // Act
    let notices = [1, 2, 3].map(pending_after_failure);

    // Assert
    assert_eq!(
        notices,
        [
            None,
            Some(Event::Failed {
                reason: "offline (3 checks in a row failed)".into(),
            }),
            None
        ]
    );
}

#[test]
fn blocked_update_queues_failure_and_retains_successful_lookup() -> Result<(), VersionError> {
    // Arrange
    let version = Version::parse("1.2.3")?;
    let mut state = UpdateState::default();

    // Act
    state.record_blocked(20, &version, "read-only install");

    // Assert
    assert_eq!(
        state,
        UpdateState {
            checked_at_ms: Some(20),
            last_ok: true,
            latest: Some("1.2.3".into()),
            error: Some("read-only install".into()),
            announced: Some("1.2.3".into()),
            pending: Some(Event::Failed {
                reason: "read-only install".into()
            }),
            ..UpdateState::default()
        }
    );
    Ok(())
}

#[test]
fn availability_notice_is_queued_only_for_a_new_version() -> Result<(), VersionError> {
    // Arrange
    let version = Version::parse("1.2.3")?;
    let available_after = |previous: &str| {
        let mut state = UpdateState {
            announced: Some(previous.into()),
            ..UpdateState::default()
        };
        state.record_available(&version);
        (state.announced, state.pending)
    };

    // Act
    let notices = ["1.2.2", "1.2.3"].map(available_after);

    // Assert
    assert_eq!(
        notices,
        [
            (
                Some("1.2.3".into()),
                Some(Event::Available {
                    version: "1.2.3".into()
                })
            ),
            (Some("1.2.3".into()), None),
        ]
    );
    Ok(())
}

#[test]
fn successful_install_queues_notice_and_resets_announcement() -> Result<(), VersionError> {
    // Arrange
    let from = Version::parse("1.2.2")?;
    let to = Version::parse("1.2.3")?;
    let mut state = UpdateState {
        announced: Some("1.2.3".into()),
        error: Some("previous error".into()),
        ..UpdateState::default()
    };

    // Act
    state.record_updated(&from, &to);

    // Assert
    assert_eq!(
        state,
        UpdateState {
            latest: Some("1.2.3".into()),
            pending: Some(Event::Updated {
                from: "1.2.2".into(),
                to: "1.2.3".into()
            }),
            ..UpdateState::default()
        }
    );
    Ok(())
}

#[test]
fn taking_pending_returns_and_consumes_the_notice() {
    // Arrange
    let notice = Event::Failed {
        reason: "offline".into(),
    };
    let mut state = UpdateState {
        pending: Some(notice.clone()),
        ..UpdateState::default()
    };

    // Act
    let consumed = state.take_pending();

    // Assert
    assert_eq!((consumed, state.pending), (Some(notice), None));
}

#[test]
fn failure_notice_displays_the_reason() {
    // Arrange
    let notice = Event::Failed {
        reason: "offline".into(),
    };

    // Act
    let text = notice.to_string();

    // Assert
    assert_eq!(text, "cannot update: offline");
}
