mod block_scalar;
mod core_schema;

use super::{ParseError, YamlValue, parse};

fn field(text: &str, key: &str) -> Result<Option<YamlValue>, ParseError> {
    let (mut parsed, _) = parse(text)?;
    Ok(parsed.fields.remove(key))
}

#[test]
fn sequence_keeps_empty_and_commented_items_separate_from_siblings() -> Result<(), ParseError> {
    // Arrange
    let source =
        "items:\r\n  -\r\n  - # comment\r\n  - first\r\n  -\r\n    - child\r\n  - tail\r\n";

    // Act
    let items = field(source, "items")?;

    // Assert
    use YamlValue::{Null, Seq, Str};
    assert_eq!(
        items,
        Some(Seq(vec![
            Null,
            Null,
            Str("first".into()),
            Seq(vec![Str("child".into())]),
            Str("tail".into())
        ]))
    );
    Ok(())
}

#[test]
fn indentless_sequence_belongs_to_its_mapping_key() -> Result<(), ParseError> {
    // Arrange
    let source = "items:\n- first\n- second\nnext: ready\n";

    // Act
    let items = field(source, "items")?;

    // Assert
    assert_eq!(
        items,
        Some(YamlValue::Seq(vec![
            YamlValue::Str("first".into()),
            YamlValue::Str("second".into())
        ]))
    );
    Ok(())
}

#[test]
fn an_outdented_sequence_belongs_to_the_enclosing_mapping() -> Result<(), ParseError> {
    // Arrange
    let source = "items:\n  -\n    optional:\n  - last\n";

    // Act
    let items = field(source, "items")?;

    // Assert
    assert_eq!(
        items,
        Some(YamlValue::Seq(vec![
            YamlValue::Map([("optional".into(), YamlValue::Null)].into()),
            YamlValue::Str("last".into()),
        ]))
    );
    Ok(())
}

#[test]
fn same_indent_mapping_key_does_not_become_a_nested_mapping() -> Result<(), ParseError> {
    // Arrange
    let source = "optional:\nnext: ready\n";

    // Act
    let optional = field(source, "optional")?;

    // Assert
    assert_eq!(optional, Some(YamlValue::Null));
    Ok(())
}

#[test]
fn block_depth_limit_allows_exactly_thirty_two_mapping_levels() {
    // Arrange
    let nested = |depth| {
        (0..depth)
            .map(|indent| format!("{}key:\n", " ".repeat(indent)))
            .collect::<String>()
    };

    // Act
    let accepted = [31, 32, 33].map(|depth| parse(&nested(depth)).is_ok());

    // Assert
    assert_eq!(accepted, [true, true, false]);
}

#[test]
fn yaml_disallows_tab_indentation_and_unescaped_control_characters() {
    // Arrange
    let cases = ["\tx: name\n", "x: na\u{7}me", "x:\tname\n"];

    // Act
    let parses = cases.map(|source| parse(source).is_ok());

    // Assert
    assert_eq!(parses, [false, false, true]);
}

#[test]
fn nested_block_sequences_contribute_to_the_same_yaml_depth_limit() {
    // Arrange
    let nested = |items| {
        let rows = (1..=items)
            .map(|indent| format!("{}-\n", " ".repeat(indent)))
            .collect::<String>();
        format!("items:\n{rows}")
    };

    // Act
    let accepted = [30, 31, 32].map(|items| parse(&nested(items)).is_ok());

    // Assert
    assert_eq!(accepted, [true, true, false]);
}

#[test]
fn a_mapping_cannot_attach_an_indented_field_after_an_inline_value() {
    // Arrange
    let source = "name: demo\n  extra: unexpected\n";

    // Act
    let failure = parse(source).err();

    // Assert
    assert_eq!(failure, Some(super::super::INVALID_YAML));
}
