use skill_issue_domain::breaker::{RetryAfterDiagnostic, parse_retry_after};

#[test]
fn valid_delta_seconds_returns_exact_milliseconds() {
    // Arrange
    let header = "120";

    // Act
    let (delta, diag) = parse_retry_after(header, 1_000, 60_000);

    // Assert
    assert_eq!(delta, 120_000);
    assert_eq!(diag, RetryAfterDiagnostic::ValidDelta);
}

#[test]
fn valid_imf_fixdate_with_matching_weekday_parses_delta() {
    // Arrange
    let header = "Thu, 01 Jan 1970 00:02:00 GMT";

    // Act
    let (delta, diag) = parse_retry_after(header, 1_000, 60_000);

    // Assert
    assert_eq!(delta, 119_000);
    assert_eq!(diag, RetryAfterDiagnostic::ValidHttpDate);
}

#[test]
fn malformed_weekday_falls_back_to_cooldown_with_diagnostic() {
    // Arrange
    let header = "Foo, 01 Jan 2027 00:00:00 GMT";

    // Act
    let (delta, diag) = parse_retry_after(header, 1_000, 60_000);

    // Assert
    assert_eq!(delta, 60_000);
    assert_eq!(diag, RetryAfterDiagnostic::MalformedFallbackCooldown);
}

#[test]
fn mismatched_calendar_weekday_falls_back_to_cooldown() {
    // Arrange: 1970-01-01 was Thursday, not Friday.
    let header = "Fri, 01 Jan 1970 00:02:00 GMT";

    // Act
    let (delta, diag) = parse_retry_after(header, 1_000, 60_000);

    // Assert
    assert_eq!(delta, 60_000);
    assert_eq!(diag, RetryAfterDiagnostic::MalformedFallbackCooldown);
}

#[test]
fn overflowing_delta_seconds_saturates_with_diagnostic() {
    // Arrange
    let header = "999999999999999999999999";

    // Act
    let (delta, diag) = parse_retry_after(header, 1_000, 60_000);

    // Assert
    assert_eq!(delta, i64::MAX);
    assert_eq!(diag, RetryAfterDiagnostic::OverflowSaturated);
}

#[test]
fn imf_fixdate_double_space_falls_back_to_cooldown() {
    // Arrange
    let header = "Thu, 01  Jan 1970 00:02:00 GMT";

    // Act
    let result = parse_retry_after(header, 1_000, 60_000);

    // Assert
    assert_eq!(
        result,
        (60_000, RetryAfterDiagnostic::MalformedFallbackCooldown)
    );
}
