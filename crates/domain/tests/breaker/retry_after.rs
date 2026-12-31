use skill_issue_domain::breaker::{
    RetryAfterDiagnostic, parse_retry_after, parse_retry_after_delta_ms,
};

macro_rules! date_case {
    ($name:ident, $header:literal, $now:expr, $result:expr) => {
        #[test]
        fn $name() {
            // Arrange
            let header = $header;

            // Act
            let actual = parse_retry_after(header, $now, 17_000);

            // Assert
            assert_eq!(actual, $result);
        }
    };
}

const INVALID_DATE: (i64, RetryAfterDiagnostic) =
    (17_000, RetryAfterDiagnostic::MalformedFallbackCooldown);

date_case!(
    http_date_accepts_the_last_day_of_a_thirty_day_month,
    "Wed, 30 Jun 2021 00:00:00 GMT",
    0,
    (1_625_011_200_000, RetryAfterDiagnostic::ValidHttpDate)
);
date_case!(
    http_date_accepts_the_last_day_of_non_leap_february,
    "Tue, 28 Feb 2023 00:00:00 GMT",
    0,
    (1_677_542_400_000, RetryAfterDiagnostic::ValidHttpDate)
);

date_case!(
    http_date_at_current_time_falls_back,
    "Thu, 01 Jan 1970 00:02:00 GMT",
    120_000,
    INVALID_DATE
);
date_case!(
    http_date_converts_hours_minutes_and_seconds,
    "Thu, 01 Jan 1970 01:02:03 GMT",
    0,
    (3_723_000, RetryAfterDiagnostic::ValidHttpDate)
);
date_case!(
    http_date_accepts_leap_day_in_a_four_hundred_year_boundary,
    "Tue, 29 Feb 2000 00:00:00 GMT",
    0,
    (951_782_400_000, RetryAfterDiagnostic::ValidHttpDate)
);
date_case!(
    http_date_accepts_regular_leap_day,
    "Thu, 29 Feb 2024 00:00:00 GMT",
    0,
    (1_709_164_800_000, RetryAfterDiagnostic::ValidHttpDate)
);
date_case!(
    http_date_rejects_leap_day_in_a_non_leap_century,
    "Mon, 29 Feb 2100 00:00:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_rejects_leap_day_in_a_common_year,
    "Wed, 29 Feb 2023 00:00:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_rejects_april_31,
    "Sat, 31 Apr 2021 00:00:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_rejects_dates_before_the_unix_epoch,
    "Wed, 31 Dec 1969 23:59:59 GMT",
    -2_000,
    INVALID_DATE
);
date_case!(
    http_date_requires_gmt,
    "Thu, 01 Jan 1970 00:02:00 UTC",
    0,
    INVALID_DATE
);
date_case!(
    http_date_requires_two_day_digits,
    "Thu, 1 Jan 1970 00:02:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_requires_four_year_digits,
    "Thu, 01 Jan 01970 00:02:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_rejects_non_decimal_day,
    "Tue, 1: Jan 1970 00:02:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_rejects_non_decimal_year,
    "Tue, 01 Jan 197: 00:02:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_rejects_invalid_hour,
    "Thu, 01 Jan 1970 24:00:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_rejects_invalid_minute,
    "Thu, 01 Jan 1970 00:60:00 GMT",
    0,
    INVALID_DATE
);
date_case!(
    http_date_rejects_invalid_second,
    "Thu, 01 Jan 1970 00:00:60 GMT",
    0,
    INVALID_DATE
);

#[test]
fn retry_after_delta_exposes_the_server_delay_without_a_cooldown() {
    // Arrange
    let header = "42";

    // Act
    let actual = parse_retry_after_delta_ms(header, 1_000);

    // Assert
    assert_eq!(actual, Some(42_000));
}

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
