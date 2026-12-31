use super::{ParseError, YamlValue, field, parse};
use crate::safety::skill_doc::INVALID_YAML;

#[test]
fn quoted_strings_decode_unicode_escapes_and_doubled_single_quotes() -> Result<(), ParseError> {
    // Arrange
    let source = r#"values: ["\x41\u00E9\U0001F642\t", 'it''s literal\n']"#;

    // Act
    let values = field(source, "values")?;

    // Assert
    assert_eq!(
        values,
        Some(YamlValue::Seq(vec![
            YamlValue::Str("Aé🙂\t".into()),
            YamlValue::Str("it's literal\\n".into()),
        ]))
    );
    Ok(())
}

#[test]
fn plain_core_schema_recognizes_signed_and_radix_numbers_without_retyping_incomplete_prefixes()
-> Result<(), ParseError> {
    // Arrange
    let source = "values: [null, false, -25, +25, 0xAf, 0o17, 0x, 0o, 0xg, 0o8, +, .5, -2.5]\n";

    // Act
    let values = field(source, "values")?;

    // Assert
    use YamlValue::{Bool, Float, Int, Null, Seq, Str};
    assert_eq!(
        values,
        Some(Seq(vec![
            Null,
            Bool(false),
            Int(-25),
            Int(25),
            Int(175),
            Int(15),
            Str("0x".into()),
            Str("0o".into()),
            Str("0xg".into()),
            Str("0o8".into()),
            Str("+".into()),
            Float(0.5),
            Float(-2.5),
        ]))
    );
    Ok(())
}

#[test]
fn core_schema_recognizes_signed_infinity() -> Result<(), ParseError> {
    // Arrange
    let source = "limits: [-.inf, +.Inf]\n";

    // Act
    let limits = field(source, "limits")?;

    // Assert
    assert_eq!(
        limits,
        Some(YamlValue::Seq(vec![
            YamlValue::Float(f64::NEG_INFINITY),
            YamlValue::Float(f64::INFINITY),
        ]))
    );
    Ok(())
}

#[test]
fn core_schema_recognizes_nan_as_a_float() -> Result<(), ParseError> {
    // Arrange
    let source = "value: .NaN";

    // Act
    let nan = matches!(field(source, "value")?, Some(YamlValue::Float(value)) if value.is_nan());

    // Assert
    assert!(nan);
    Ok(())
}

#[test]
fn quoted_block_scalar_comments_require_a_separator() {
    // Arrange
    let inputs = ["key: \"a\" # valid", "key: \"a\"# bad", "key: \"a\" suffix"];

    // Act
    let results = inputs.map(|source| field(source, "key"));

    // Assert
    assert_eq!(
        results,
        [
            Ok(Some(YamlValue::Str("a".into()))),
            Err(INVALID_YAML),
            Err(INVALID_YAML)
        ]
    );
}

#[test]
fn reserved_plain_scalar_starts_are_rejected_but_punctuation_without_separation_is_literal() {
    // Arrange
    let inputs = [
        "key: !tag",
        "key: : invalid",
        "key: ? invalid",
        "key: ?yes",
        "key: http://example",
    ];

    // Act
    let results = inputs.map(|source| field(source, "key"));

    // Assert
    assert_eq!(
        results,
        [
            Err(INVALID_YAML),
            Err(INVALID_YAML),
            Err(INVALID_YAML),
            Ok(Some(YamlValue::Str("?yes".into()))),
            Ok(Some(YamlValue::Str("http://example".into()))),
        ]
    );
}

#[test]
fn nested_flow_maps_and_sequences_share_the_same_depth_limit() {
    // Arrange
    let arrays = |depth| format!("value: {}leaf{}", "[".repeat(depth), "]".repeat(depth));
    let maps = |depth| format!("value: {}leaf{}", "{k: ".repeat(depth), "}".repeat(depth));

    // Act
    let valid = [arrays(31), arrays(32), maps(31), maps(32)].map(|source| parse(&source).is_ok());

    // Assert
    assert_eq!(valid, [true, false, true, false]);
}

#[test]
fn block_mapping_keys_require_separation_before_flow_values() {
    // Arrange
    let inputs = [
        "key: [entry]",
        "key:[entry]",
        "\"key\": [entry]",
        "\"key\":[entry]",
    ];

    // Act
    let valid = inputs.map(|source| parse(source).is_ok());

    // Assert
    assert_eq!(valid, [true, false, true, false]);
}
