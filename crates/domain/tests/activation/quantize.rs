use skill_issue_domain::DomainError;
use skill_issue_domain::activation::{
    quantize_json_decimal_bps, quantize_rational_bps, quantize_score_bps,
};

#[test]
fn f64_0_35005_uses_exact_binary_value_yielding_3500() -> Result<(), DomainError> {
    // Arrange: exact binary64 value of 0.35005 is 788242524780521 / 2^51 < 0.35005.
    let score = 0.35005_f64;

    // Act
    let bps = quantize_score_bps(score)?;

    // Assert
    assert_eq!(bps, 3_500);
    Ok(())
}

#[test]
fn f64_0_64995_uses_exact_binary_value_yielding_6500() -> Result<(), DomainError> {
    // Arrange: exact binary64 value of 0.64995 is 1463557288904727 / 2^51 > 0.64995.
    let score = 0.64995_f64;

    // Act
    let bps = quantize_score_bps(score)?;

    // Assert
    assert_eq!(bps, 6_500);
    Ok(())
}

#[test]
fn f64_negative_zero_normalizes_to_zero() -> Result<(), DomainError> {
    // Arrange
    let score = -0.0_f64;

    // Act
    let bps = quantize_score_bps(score)?;

    // Assert
    assert_eq!(bps, 0);
    Ok(())
}

#[test]
fn f64_exact_binary_tie_1_32_rounds_half_up_to_313() -> Result<(), DomainError> {
    // Arrange
    let score = 1.0_f64 / 32.0;

    // Act
    let bps = quantize_score_bps(score)?;

    // Assert
    assert_eq!(bps, 313);
    Ok(())
}

#[test]
fn f64_nan_is_rejected() {
    // Arrange
    let score = f64::NAN;

    // Act
    let result = quantize_score_bps(score);

    // Assert
    assert_eq!(result, Err(DomainError::NonFiniteScore));
}

#[test]
fn f64_above_one_clamps_to_10000() -> Result<(), DomainError> {
    // Arrange
    let score = 1.5_f64;

    // Act
    let bps = quantize_score_bps(score)?;

    // Assert
    assert_eq!(bps, 10_000);
    Ok(())
}

#[test]
fn rational_wide_denominator_never_overflows() -> Result<(), DomainError> {
    // Arrange
    let num = 1_i128;
    let den = (i128::MAX / 2) + 1;

    // Act
    let bps = quantize_rational_bps(num, den)?;

    // Assert
    assert_eq!(bps, 0);
    Ok(())
}

#[test]
fn rational_exact_half_tie_rounds_up() -> Result<(), DomainError> {
    // Arrange
    let num = 1_i128;
    let den = 32_i128;

    // Act
    let bps = quantize_rational_bps(num, den)?;

    // Assert
    assert_eq!(bps, 313);
    Ok(())
}

#[test]
fn json_decimal_0_64995_rounds_half_up_to_6500() -> Result<(), DomainError> {
    // Arrange
    let lexeme = "0.64995";

    // Act
    let bps = quantize_json_decimal_bps(lexeme)?;

    // Assert
    assert_eq!(bps, 6_500);
    Ok(())
}

#[test]
fn json_decimal_0_35005_rounds_half_up_to_3501() -> Result<(), DomainError> {
    // Arrange
    let lexeme = "0.35005";

    // Act
    let bps = quantize_json_decimal_bps(lexeme)?;

    // Assert
    assert_eq!(bps, 3_501);
    Ok(())
}

#[test]
fn json_decimal_rejects_leading_plus() {
    // Arrange
    let lexeme = "+0.5";

    // Act
    let result = quantize_json_decimal_bps(lexeme);

    // Assert
    assert_eq!(result, Err(DomainError::InvalidDecimal("+0.5".to_string())));
}

#[test]
fn json_decimal_rejects_leading_zero() {
    // Arrange
    let lexeme = "01";

    // Act
    let result = quantize_json_decimal_bps(lexeme);

    // Assert
    assert_eq!(result, Err(DomainError::InvalidDecimal("01".to_string())));
}

#[test]
fn json_decimal_rejects_omitted_integer_digits() {
    // Arrange
    let lexeme = ".5";

    // Act
    let result = quantize_json_decimal_bps(lexeme);

    // Assert
    assert_eq!(result, Err(DomainError::InvalidDecimal(".5".to_string())));
}

#[test]
fn json_decimal_rejects_trailing_dot() {
    // Arrange
    let lexeme = "1.";

    // Act
    let result = quantize_json_decimal_bps(lexeme);

    // Assert
    assert_eq!(result, Err(DomainError::InvalidDecimal("1.".to_string())));
}

#[test]
fn json_decimal_rejects_empty_exponent() {
    // Arrange
    let lexeme = "1e";

    // Act
    let result = quantize_json_decimal_bps(lexeme);

    // Assert
    assert_eq!(result, Err(DomainError::InvalidDecimal("1e".to_string())));
}
