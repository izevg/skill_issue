use super::{ParseError, YamlValue, field, parse};

#[test]
fn explicit_block_indent_is_relative_to_the_parent_and_allows_exact_indent()
-> Result<(), ParseError> {
    // Arrange
    let source = "  text: |3- # comment\n     first\tword\n      second\n  next: done\n";

    // Act
    let text = field(source, "text")?;

    // Assert
    assert_eq!(text, Some(YamlValue::Str("first\tword\n second".into())));
    Ok(())
}

#[test]
fn block_header_rejects_an_uncommented_suffix_or_repeated_indicator() {
    // Arrange
    let headers = ["| invalid", "|+-", "|++", "|22", "|-+", "|+ # valid"];

    // Act
    let valid = headers.map(|header| parse(&format!("text: {header}\n  first\n")).is_ok());

    // Assert
    assert_eq!(valid, [false, false, false, false, false, true]);
}

#[test]
fn folded_block_preserves_blank_and_more_indented_lines_and_keeps_trailing_breaks()
-> Result<(), ParseError> {
    // Arrange
    let source = "text: >+\n  one\n  two\n\n  three\n   four\n  five\n\n\nnext: done\n";

    // Act
    let text = field(source, "text")?;

    // Assert
    assert_eq!(
        text,
        Some(YamlValue::Str("one two\n\nthree\n four\nfive\n\n".into()))
    );
    Ok(())
}

#[test]
fn keep_chomp_preserves_blank_only_rows_and_supplies_a_single_final_break() -> Result<(), ParseError>
{
    // Arrange
    let source = "blank: |+\n\n\ntext: |+\n value\n";
    let (parsed, _) = parse(source)?;

    // Act
    let values = ["blank", "text"].map(|key| parsed.fields.get(key));

    // Assert
    assert_eq!(
        values,
        [
            Some(&YamlValue::Str("\n\n".into())),
            Some(&YamlValue::Str("value\n".into()))
        ]
    );
    Ok(())
}

#[test]
fn automatic_block_indent_stops_before_a_sibling_mapping_entry() -> Result<(), ParseError> {
    // Arrange
    let source = "  text: |\n   first\n  next: done\n";

    // Act
    let text = field(source, "text")?;

    // Assert
    assert_eq!(text, Some(YamlValue::Str("first\n".into())));
    Ok(())
}
