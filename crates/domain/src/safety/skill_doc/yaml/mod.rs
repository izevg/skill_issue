//! Bounded subset of YAML 1.2 block mappings, block sequences and inline values.

mod block_scalar;
mod inline;

use std::collections::BTreeMap;

use super::{DUPLICATE_KEY, FieldSpan, INVALID_YAML, ParseError, ParsedFrontmatter, ValueSpans};
use inline::{finish, key, value};

const MAX_DEPTH: usize = 32;

/// YAML value types accepted at the domain validation boundary.
#[derive(Debug, Clone, PartialEq)]
pub enum YamlValue {
    /// Null value.
    Null,
    /// Boolean.
    Bool(bool),
    /// Integer.
    Int(i128),
    /// Floating-point number.
    Float(f64),
    /// String.
    Str(String),
    /// Ordered sequence.
    Seq(Vec<Self>),
    /// Mapping with string keys.
    Map(BTreeMap<String, Self>),
}

struct Line<'a> {
    content: &'a str,
    indent: usize,
    offset: usize,
    end: usize,
}

fn block_lines(text: &str) -> Result<Vec<Line<'_>>, ParseError> {
    let mut lines = Vec::new();
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let row = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        let content = row.trim_start_matches(' ');
        if content.starts_with('\t') || row.chars().any(|ch| ch.is_control() && ch != '\t') {
            return Err(INVALID_YAML);
        }
        let end = offset + raw.len();
        if !content.is_empty() && !content.starts_with('#') {
            lines.push(Line {
                content,
                indent: row.len() - content.len(),
                offset,
                end,
            });
        }
        offset = end;
    }
    Ok(lines)
}

fn sequence_rest(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('-')?;
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then_some(rest)
}

#[derive(Default)]
struct Block<'a> {
    source: &'a str,
    lines: &'a [Line<'a>],
    spans: ValueSpans,
}

impl Block<'_> {
    fn parse_value(
        &mut self,
        raw: &str,
        indent: usize,
        line_end: usize,
        value_start: usize,
        depth: usize,
    ) -> Result<(YamlValue, usize, usize), ParseError> {
        if depth > MAX_DEPTH {
            return Err(INVALID_YAML);
        }
        let raw = raw.trim_start_matches([' ', '\t']);
        if raw.is_empty() || raw.starts_with('#') {
            return self
                .nested_block(indent, line_end, depth)
                .map(|(value, end)| (value, 0, end));
        }
        if let Some(header) = block_scalar::parse_header(raw)? {
            let (text, end) = block_scalar::parse_body(self.source, line_end, indent, header)?;
            let skip = self
                .lines
                .iter()
                .take_while(|line| line.offset < end)
                .count();
            self.lines = &self.lines[skip..];
            let span_len = end
                .saturating_sub(value_start)
                .min(self.source.len().saturating_sub(value_start));
            return Ok((YamlValue::Str(text), span_len, end));
        }
        let mut remaining = raw;
        let parsed = value(&mut remaining, false, depth)?;
        finish(remaining)?;
        let consumed = raw.len() - remaining.len();
        Ok((parsed, consumed, value_start + consumed))
    }

    fn nested_block(
        &mut self,
        indent: usize,
        line_end: usize,
        depth: usize,
    ) -> Result<(YamlValue, usize), ParseError> {
        let Some(next) = self.lines.first() else {
            return Ok((YamlValue::Null, trim_line_end(self.source, line_end)));
        };
        if next.indent < indent {
            return Ok((YamlValue::Null, trim_line_end(self.source, line_end)));
        }
        if sequence_rest(next.content).is_some() {
            return self.sequence(next.indent, line_end, depth);
        }
        if next.indent > indent {
            return self.mapping(next.indent, depth);
        }
        Ok((YamlValue::Null, trim_line_end(self.source, line_end)))
    }

    fn sequence(
        &mut self,
        indent: usize,
        fallback_end: usize,
        depth: usize,
    ) -> Result<(YamlValue, usize), ParseError> {
        let mut items = Vec::new();
        let mut last_end = trim_line_end(self.source, fallback_end);
        while let Some((line, remaining)) = self.lines.split_first() {
            let Some(rest) = sequence_rest(line.content).filter(|_| line.indent == indent) else {
                break;
            };
            self.lines = remaining;
            let text = rest.trim_start_matches([' ', '\t']);
            let (item, _, end) = if (text.is_empty() || text.starts_with('#'))
                && remaining.first().is_some_and(|next| next.indent == indent)
            {
                (YamlValue::Null, 0, trim_line_end(self.source, line.end))
            } else {
                let value_start = line.offset + indent + line.content.len() - text.len();
                self.parse_value(rest, indent, line.end, value_start, depth + 1)?
            };
            last_end = end.max(trim_line_end(self.source, line.end));
            items.push(item);
        }
        Ok((YamlValue::Seq(items), last_end))
    }

    fn record_top_level_span(
        &mut self,
        field: &str,
        item: &YamlValue,
        inline: Option<std::ops::Range<usize>>,
        whole: std::ops::Range<usize>,
    ) {
        if let Some(range) =
            inline.filter(|_| matches!(item, YamlValue::Str(_) | YamlValue::Seq(_)))
        {
            self.spans
                .insert(field.to_owned(), FieldSpan::Inline(range));
        } else if field == "keywords" {
            self.spans
                .insert(field.to_owned(), FieldSpan::WholeLine(whole));
        }
    }

    fn mapping(&mut self, indent: usize, depth: usize) -> Result<(YamlValue, usize), ParseError> {
        let mut fields = BTreeMap::new();
        let mut last_end = 0;
        while let Some((line, remaining)) = self.lines.split_first() {
            if line.indent != indent || sequence_rest(line.content).is_some() {
                break;
            }
            self.lines = remaining;
            let mut rest = line.content;
            let field = key(&mut rest, false)?;
            let text = rest.trim_start_matches([' ', '\t']);
            let start = line.offset + indent + line.content.len() - text.len();
            let (item, consumed, block_end) =
                self.parse_value(rest, indent, line.end, start, depth + 1)?;
            last_end = block_end.max(trim_line_end(self.source, line.end));
            if depth == 0 {
                let inline = (consumed > 0).then_some(start..start + consumed);
                let whole = line.offset..block_end.min(self.source.len());
                self.record_top_level_span(&field, &item, inline, whole);
            }
            if fields.insert(field, item).is_some() {
                return Err(DUPLICATE_KEY);
            }
        }
        Ok((YamlValue::Map(fields), last_end))
    }
}

fn trim_line_end(source: &str, end: usize) -> usize {
    let slice = &source[..end.min(source.len())];
    if slice.ends_with("\r\n") {
        slice.len() - 2
    } else if slice.ends_with('\n') {
        slice.len() - 1
    } else {
        slice.len()
    }
}

/// Parses one single-line YAML string scalar and returns `(value, trailing_suffix)`.
pub(super) fn parse_inline_scalar(raw: &str) -> Option<(String, &str)> {
    let mut remaining = raw.trim_start_matches([' ', '\t']);
    if remaining.is_empty() || remaining.starts_with('#') {
        return None;
    }
    let Ok(YamlValue::Str(parsed)) = value(&mut remaining, false, 1) else {
        return None;
    };
    let Ok(()) = finish(remaining) else {
        return None;
    };
    Some((parsed, remaining))
}

pub(super) fn parse(text: &str) -> Result<(ParsedFrontmatter, ValueSpans), ParseError> {
    let lines = block_lines(text)?;
    let mut block = Block {
        source: text,
        lines: &lines,
        ..Block::default()
    };
    let indent = lines.first().map_or(0, |line| line.indent);
    let (YamlValue::Map(fields), _) = block.mapping(indent, 0)? else {
        return Err(INVALID_YAML);
    };
    if !block.lines.is_empty() {
        return Err(INVALID_YAML);
    }
    Ok((ParsedFrontmatter { fields }, block.spans))
}
