//! YAML 1.2 core scalars and bounded flow collections.

use super::{DUPLICATE_KEY, INVALID_YAML, MAX_DEPTH, ParseError, YamlValue};
use std::collections::BTreeMap;

fn pop(input: &mut &str) -> Option<char> {
    let next = input.chars().next()?;
    *input = &input[next.len_utf8()..];
    Some(next)
}

fn whitespace(input: &mut &str) {
    *input = input.trim_start_matches([' ', '\t']);
}

pub(super) fn finish(rest: &str) -> Result<(), ParseError> {
    if rest.is_empty()
        || rest.starts_with([' ', '\t'])
            && (rest.trim().is_empty() || rest.trim_start().starts_with('#'))
    {
        Ok(())
    } else {
        Err(INVALID_YAML)
    }
}

fn unicode_escape(input: &mut &str, width: usize) -> Result<char, ParseError> {
    let digits = input.get(..width).ok_or(INVALID_YAML)?;
    let scalar = u32::from_str_radix(digits, 16).map_err(|_| INVALID_YAML)?;
    *input = &input[width..];
    char::from_u32(scalar).ok_or(INVALID_YAML)
}

const ESCAPES: &[(char, char)] = &[
    ('0', '\0'),
    ('a', '\u{7}'),
    ('b', '\u{8}'),
    ('t', '\t'),
    ('\t', '\t'),
    ('n', '\n'),
    ('v', '\u{b}'),
    ('f', '\u{c}'),
    ('r', '\r'),
    ('e', '\u{1b}'),
    (' ', ' '),
    ('"', '"'),
    ('/', '/'),
    ('\\', '\\'),
    ('N', '\u{85}'),
    ('_', '\u{a0}'),
    ('L', '\u{2028}'),
    ('P', '\u{2029}'),
];

fn escaped(input: &mut &str) -> Result<char, ParseError> {
    match pop(input).ok_or(INVALID_YAML)? {
        'x' => unicode_escape(input, 2),
        'u' => unicode_escape(input, 4),
        'U' => unicode_escape(input, 8),
        ch => ESCAPES
            .iter()
            .find(|(key, _)| *key == ch)
            .map(|(_, value)| *value)
            .ok_or(INVALID_YAML),
    }
}

fn quoted(input: &mut &str) -> Result<String, ParseError> {
    let quote = pop(input).ok_or(INVALID_YAML)?;
    let mut text = String::new();
    while let Some(ch) = pop(input) {
        if ch == quote {
            if quote == '\'' && take(input, '\'') {
                text.push(ch);
                continue;
            }
            return Ok(text);
        }
        text.push(if ch == '\\' && quote == '"' {
            escaped(input)?
        } else {
            ch
        });
    }
    Err(INVALID_YAML)
}

fn separated(rest: &str, flow: bool) -> bool {
    rest.is_empty()
        || rest.starts_with([' ', '\t'])
        || flow && rest.starts_with([',', ']', '}', '[', '{'])
}

fn valid_plain_start(text: &str, flow: bool) -> bool {
    let mut rest = text;
    let Some(first) = pop(&mut rest) else {
        return false;
    };
    match first {
        '-' | '?' | ':' => !separated(rest, flow),
        '!' | '&' | '*' | '#' | '|' | '>' | '@' | '\x60' | '%' | ',' | '[' | ']' | '{' | '}' => {
            false
        }
        _ => true,
    }
}

fn plain_len(text: &str, flow: bool) -> usize {
    let mut space = false;
    for (i, ch) in text.char_indices() {
        let rest = &text[i + ch.len_utf8()..];
        if ch == ':' && separated(rest, flow)
            || ch == '#' && space
            || flow && matches!(ch, '[' | ']' | '{' | '}' | ',')
        {
            return text[..i].trim_end_matches([' ', '\t']).len();
        }
        space = matches!(ch, ' ' | '\t');
    }
    text.trim_end_matches([' ', '\t']).len()
}

fn plain<'a>(input: &mut &'a str, flow: bool) -> Result<&'a str, ParseError> {
    if !valid_plain_start(input, flow) {
        return Err(INVALID_YAML);
    }
    let (text, rest) = input.split_at(plain_len(input, flow));
    *input = rest;
    Ok(text)
}

fn unsigned(text: &str) -> &str {
    text.strip_prefix(['+', '-']).unwrap_or(text)
}

fn radix_integer(text: &str) -> Option<(u32, &str)> {
    if let Some(hex) = text
        .strip_prefix("0x")
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        Some((16, hex))
    } else if let Some(oct) = text
        .strip_prefix("0o")
        .filter(|s| !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'7')))
    {
        Some((8, oct))
    } else {
        None
    }
}

fn numeric(text: &str) -> Result<YamlValue, ParseError> {
    let digits = unsigned(text);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse().map(YamlValue::Int).map_err(|_| INVALID_YAML);
    }
    if let Some((radix, digits)) = radix_integer(text) {
        return i128::from_str_radix(digits, radix)
            .map(YamlValue::Int)
            .map_err(|_| INVALID_YAML);
    }
    if digits.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && let Ok(number) = text.parse::<f64>()
    {
        return Ok(YamlValue::Float(number));
    }
    Ok(YamlValue::Str(text.to_string()))
}

fn scalar(text: &str) -> Result<YamlValue, ParseError> {
    match text {
        "~" | "null" | "Null" | "NULL" => Ok(YamlValue::Null),
        "true" | "True" | "TRUE" => Ok(YamlValue::Bool(true)),
        "false" | "False" | "FALSE" => Ok(YamlValue::Bool(false)),
        ".nan" | ".NaN" | ".NAN" => Ok(YamlValue::Float(f64::NAN)),
        _ if matches!(unsigned(text), ".inf" | ".Inf" | ".INF") => {
            let sign = if text.starts_with('-') { -1.0 } else { 1.0 };
            Ok(YamlValue::Float(sign * f64::INFINITY))
        }
        _ => numeric(text),
    }
}

pub(super) fn key(input: &mut &str, flow: bool) -> Result<String, ParseError> {
    let quoted_key = input.starts_with(['"', '\'']);
    let name = if quoted_key {
        quoted(input)?
    } else {
        let YamlValue::Str(name) = scalar(plain(input, flow)?)? else {
            return Err(INVALID_YAML);
        };
        name
    };
    whitespace(input);
    let rest = input.strip_prefix(':').ok_or(INVALID_YAML)?;
    if !(quoted_key && flow || separated(rest, flow)) {
        return Err(INVALID_YAML);
    }
    *input = rest;
    Ok(name)
}

fn take(input: &mut &str, ch: char) -> bool {
    if let Some(rest) = input.strip_prefix(ch) {
        *input = rest;
        true
    } else {
        false
    }
}

fn flow_items<T>(
    input: &mut &str,
    close: char,
    mut item: impl FnMut(&mut &str) -> Result<T, ParseError>,
) -> Result<Vec<T>, ParseError> {
    let mut items = Vec::new();
    loop {
        whitespace(input);
        if take(input, close) {
            return Ok(items);
        }
        items.push(item(input)?);
        whitespace(input);
        if take(input, close) {
            return Ok(items);
        }
        if !take(input, ',') {
            return Err(INVALID_YAML);
        }
    }
}

fn flow_map(input: &mut &str, depth: usize) -> Result<YamlValue, ParseError> {
    let pairs = flow_items(input, '}', |input| {
        let name = key(input, true)?;
        whitespace(input);
        let field = if input.starts_with([',', '}']) {
            YamlValue::Null
        } else {
            value(input, true, depth)?
        };
        Ok((name, field))
    })?;
    let mut fields = BTreeMap::new();
    for (key, item) in pairs {
        if fields.insert(key, item).is_some() {
            return Err(DUPLICATE_KEY);
        }
    }
    Ok(YamlValue::Map(fields))
}

pub(super) fn value(input: &mut &str, flow: bool, depth: usize) -> Result<YamlValue, ParseError> {
    if depth > MAX_DEPTH {
        return Err(INVALID_YAML);
    }
    whitespace(input);
    match input.chars().next() {
        Some('[') => {
            pop(input);
            let items = flow_items(input, ']', |input| value(input, true, depth + 1))?;
            Ok(YamlValue::Seq(items))
        }
        Some('{') => {
            pop(input);
            flow_map(input, depth + 1)
        }
        Some('"' | '\'') => quoted(input).map(YamlValue::Str),
        _ => scalar(plain(input, flow)?),
    }
}
