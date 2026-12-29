//! Bounded subset of YAML 1.2 block mappings, block sequences and inline values.

mod block_scalar;
mod inline;

use std::collections::BTreeMap;

use super::{DUPLICATE_KEY, INVALID_YAML, ParseError, ParsedFrontmatter, ValueSpans};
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
    ) -> Result<(YamlValue, usize), ParseError> {
        if depth > MAX_DEPTH {
            return Err(INVALID_YAML);
        }
        let raw = raw.trim_start_matches([' ', '\t']);
        if raw.is_empty() || raw.starts_with('#') {
            return self.nested_block(indent, depth).map(|value| (value, 0));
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
            return Ok((YamlValue::Str(text), span_len));
        }
        let mut remaining = raw;
        let parsed = value(&mut remaining, false, depth)?;
        finish(remaining)?;
        Ok((parsed, raw.len() - remaining.len()))
    }

    fn nested_block(&mut self, indent: usize, depth: usize) -> Result<YamlValue, ParseError> {
        let Some(next) = self.lines.first() else {
            return Ok(YamlValue::Null);
        };
        if next.indent < indent {
            return Ok(YamlValue::Null);
        }
        if sequence_rest(next.content).is_some() {
            return self.sequence(next.indent, depth);
        }
        if next.indent > indent {
            return self.mapping(next.indent, depth);
        }
        Ok(YamlValue::Null)
    }

    fn sequence(&mut self, indent: usize, depth: usize) -> Result<YamlValue, ParseError> {
        let mut items = Vec::new();
        while let Some((line, remaining)) = self.lines.split_first() {
            let Some(rest) = sequence_rest(line.content).filter(|_| line.indent == indent) else {
                break;
            };
            self.lines = remaining;
            let text = rest.trim_start_matches([' ', '\t']);
            let (item, _) = if (text.is_empty() || text.starts_with('#'))
                && remaining.first().is_some_and(|next| next.indent == indent)
            {
                (YamlValue::Null, 0)
            } else {
                let value_start = line.offset + indent + line.content.len() - text.len();
                self.parse_value(rest, indent, line.end, value_start, depth + 1)?
            };
            items.push(item);
        }
        Ok(YamlValue::Seq(items))
    }

    fn mapping(&mut self, indent: usize, depth: usize) -> Result<YamlValue, ParseError> {
        let mut fields = BTreeMap::new();
        while let Some((line, remaining)) = self.lines.split_first() {
            if line.indent != indent || sequence_rest(line.content).is_some() {
                break;
            }
            self.lines = remaining;
            let mut rest = line.content;
            let field = key(&mut rest, false)?;
            let text = rest.trim_start_matches([' ', '\t']);
            let start = line.offset + indent + line.content.len() - text.len();
            let (item, consumed) = self.parse_value(rest, indent, line.end, start, depth + 1)?;
            if depth == 0 && matches!(item, YamlValue::Str(_)) {
                self.spans.insert(field.clone(), start..start + consumed);
            }
            if fields.insert(field, item).is_some() {
                return Err(DUPLICATE_KEY);
            }
        }
        Ok(YamlValue::Map(fields))
    }
}

pub(super) fn parse(text: &str) -> Result<(ParsedFrontmatter, ValueSpans), ParseError> {
    let lines = block_lines(text)?;
    let mut block = Block {
        source: text,
        lines: &lines,
        ..Block::default()
    };
    let indent = lines.first().map_or(0, |line| line.indent);
    let YamlValue::Map(fields) = block.mapping(indent, 0)? else {
        return Err(INVALID_YAML);
    };
    if !block.lines.is_empty() {
        return Err(INVALID_YAML);
    }
    Ok((ParsedFrontmatter { fields }, block.spans))
}
