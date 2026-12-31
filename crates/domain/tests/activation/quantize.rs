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
    let score = f64::from_bits(0x3fa0_0000_0000_0000);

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
fn rational_fraction_below_half_does_not_round_up() {
    // Arrange
    let (numerator, denominator) = (1, 30_000);

    // Act
    let bps = quantize_rational_bps(numerator, denominator);

    // Assert
    assert_eq!(bps, Ok(0));
}

#[test]
fn decimal_rejects_whitespace_before_the_number() {
    // Arrange
    let lexeme = " 0.25";

    // Act
    let actual = quantize_json_decimal_bps(lexeme);

    // Assert
    assert_eq!(actual, Err(DomainError::InvalidDecimal(lexeme.into())));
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

macro_rules! quantization_case {
    ($name:ident, $quantize:ident, $input:expr, $expected:literal) => {
        #[test]
        fn $name() {
            // Arrange
            let input = $input;

            // Act
            let result = $quantize(input);

            // Assert
            assert_eq!(result, Ok($expected));
        }
    };
}

quantization_case!(
    binary_below_tie,
    quantize_score_bps,
    f64::from_bits(0x3f9f_ffff_ffff_ffff),
    312
);
quantization_case!(
    binary_above_tie,
    quantize_score_bps,
    f64::from_bits(0x3fa0_0000_0000_0001),
    313
);
quantization_case!(binary_positive_zero, quantize_score_bps, 0.0, 0);
quantization_case!(
    decimal_below_tie,
    quantize_json_decimal_bps,
    "0.350049999",
    3500
);
quantization_case!(decimal_next_tie, quantize_json_decimal_bps, "0.35015", 3502);
quantization_case!(decimal_minimum_tie, quantize_json_decimal_bps, "0.00005", 1);
quantization_case!(decimal_negative_half, quantize_json_decimal_bps, "-0.5", 0);
quantization_case!(
    decimal_small_negative,
    quantize_json_decimal_bps,
    "-1e-9",
    0
);
quantization_case!(
    decimal_just_above_one,
    quantize_json_decimal_bps,
    "1.00001",
    10000
);
quantization_case!(
    decimal_one_and_half,
    quantize_json_decimal_bps,
    "1.5",
    10000
);
quantization_case!(
    decimal_smt_lower_clamp,
    quantize_json_decimal_bps,
    "-0.1",
    0
);
quantization_case!(
    decimal_smt_upper_clamp,
    quantize_json_decimal_bps,
    "1.1",
    10000
);
quantization_case!(
    decimal_extreme_positive_exp,
    quantize_json_decimal_bps,
    "1e2147483648",
    10000
);
quantization_case!(
    decimal_extreme_negative_exp,
    quantize_json_decimal_bps,
    "1e-2147483648",
    0
);
quantization_case!(
    decimal_extreme_fractional_exp,
    quantize_json_decimal_bps,
    "1.5e-999999999999999999999999999999999999999",
    0
);
