//! YAML 1.2 literal (`|`) and folded (`>`) block scalar parser.

use super::super::{INVALID_YAML, ParseError};

#[derive(Clone, Copy)]
enum Chomp {
    Clip,
    Strip,
    Keep,
}

#[derive(Clone, Copy)]
pub(super) struct Header {
    folded: bool,
    chomp: Chomp,
    explicit_indent: Option<usize>,
}

pub(super) fn parse_header(raw: &str) -> Result<Option<Header>, ParseError> {
    let mut bytes = raw.bytes();
    let folded = match bytes.next() {
        Some(b'>') => true,
        Some(b'|') => false,
        _ => return Ok(None),
    };
    let rest = &raw[1..];
    let indicator = rest.split([' ', '\t']).next().unwrap_or_default();
    let after = rest[indicator.len()..].trim_start_matches([' ', '\t']);
    if !after.is_empty() && !after.starts_with('#') {
        return Err(INVALID_YAML);
    }
    let (chomp, explicit_indent) = parse_indicators(indicator)?;
    Ok(Some(Header {
        folded,
        chomp,
        explicit_indent,
    }))
}

fn parse_indicators(indicator: &str) -> Result<(Chomp, Option<usize>), ParseError> {
    let mut chomp = None;
    let mut explicit = None;
    for byte in indicator.bytes() {
        match byte {
            b'-' if chomp.is_none() => chomp = Some(Chomp::Strip),
            b'+' if chomp.is_none() => chomp = Some(Chomp::Keep),
            b'1'..=b'9' if explicit.is_none() => explicit = Some(usize::from(byte - b'0')),
            _ => return Err(INVALID_YAML),
        }
    }
    Ok((chomp.unwrap_or(Chomp::Clip), explicit))
}

struct RawRow<'a> {
    text: &'a str,
    end: usize,
}

pub(super) fn parse_body(
    source: &str,
    start: usize,
    parent_indent: usize,
    header: Header,
) -> Result<(String, usize), ParseError> {
    let rows = collect_rows(source, start, parent_indent, header.explicit_indent)?;
    let end = rows.last().map_or(start, |row| row.end);
    let Some(block_indent) = resolve_indent(&rows, parent_indent, header.explicit_indent) else {
        return Ok((empty_chomped(&rows, header.chomp), end));
    };
    let content = rows
        .iter()
        .map(|row| strip_indent(row.text, block_indent))
        .collect::<Vec<_>>();
    let body = if header.folded {
        fold_lines(&content)
    } else {
        content.join("\n")
    };
    Ok((apply_chomp(body, header.chomp), end))
}

fn collect_rows(
    source: &str,
    start: usize,
    parent_indent: usize,
    explicit_indent: Option<usize>,
) -> Result<Vec<RawRow<'_>>, ParseError> {
    let min_indent = explicit_indent.map_or(parent_indent + 1, |n| parent_indent + n);
    let mut rows = Vec::new();
    let mut offset = start;
    for raw in source[start..].split_inclusive('\n') {
        let text = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        let spaces = text.bytes().take_while(|b| *b == b' ').count();
        let rest = &text[spaces..];
        if !rest.is_empty() {
            if spaces < min_indent {
                break;
            }
            if text.chars().any(|ch| ch.is_control() && ch != '\t') {
                return Err(INVALID_YAML);
            }
        }
        offset += raw.len();
        rows.push(RawRow { text, end: offset });
    }
    Ok(rows)
}

fn resolve_indent(
    rows: &[RawRow<'_>],
    parent_indent: usize,
    explicit_indent: Option<usize>,
) -> Option<usize> {
    let first_non_blank = rows
        .iter()
        .find(|row| !row.text.trim_start_matches(' ').is_empty())?;
    let auto = first_non_blank
        .text
        .bytes()
        .take_while(|b| *b == b' ')
        .count();
    Some(explicit_indent.map_or(auto, |n| parent_indent + n))
}

fn strip_indent(line: &str, indent: usize) -> &str {
    let spaces = line.bytes().take_while(|b| *b == b' ').count();
    if spaces >= indent {
        &line[indent..]
    } else {
        &line[spaces..]
    }
}

fn empty_chomped(rows: &[RawRow<'_>], chomp: Chomp) -> String {
    match chomp {
        Chomp::Keep => "\n".repeat(rows.len()),
        Chomp::Clip | Chomp::Strip => String::new(),
    }
}

fn fold_lines(lines: &[&str]) -> String {
    let trailing = lines
        .iter()
        .rev()
        .take_while(|line| line.is_empty())
        .count();
    let active = &lines[..lines.len() - trailing];
    let mut out = String::new();
    let mut index = 0;
    while index < active.len() {
        let line = active[index];
        if index > 0 {
            let prev = active[index - 1];
            let prev_more = prev.starts_with([' ', '\t']);
            let curr_more = line.starts_with([' ', '\t']);
            if line.is_empty() || prev.is_empty() || prev_more || curr_more {
                out.push('\n');
            } else {
                out.push(' ');
            }
        }
        out.push_str(line);
        index += 1;
    }
    out.push_str(&"\n".repeat(trailing));
    out
}

fn apply_chomp(mut text: String, chomp: Chomp) -> String {
    let trimmed_len = text.trim_end_matches('\n').len();
    match chomp {
        Chomp::Strip => text.truncate(trimmed_len),
        Chomp::Clip => {
            text.truncate(trimmed_len);
            if !text.is_empty() {
                text.push('\n');
            }
        }
        Chomp::Keep => {
            if trimmed_len == text.len() && !text.is_empty() {
                text.push('\n');
            }
        }
    }
    text
}
