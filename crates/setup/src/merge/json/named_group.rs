//! Splice only the named Antigravity group out of an already validated JSON object.

use std::ops::Range;

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::GROUP;

struct Member {
    key: Range<usize>,
    value: Range<usize>,
    separator: usize,
    previous_separator: Option<usize>,
}

pub(super) fn replace(source: &str, group: Option<&Value>) -> Result<String, String> {
    let (member, close, nonempty) = locate(source)?;
    match (member, group) {
        (Some(member), Some(value)) => Ok(splice(source, member.value, &group_text(value)?)),
        (Some(member), None) => Ok(splice(source, removal(source, &member), "")),
        (None, Some(value)) => {
            let comma = if nonempty { "," } else { "" };
            let member = format!("{comma}\n  \"{GROUP}\": {}\n", group_text(value)?);
            Ok(splice(source, close..close, &member))
        }
        (None, None) => Ok(source.to_owned()),
    }
}

fn removal(source: &str, member: &Member) -> Range<usize> {
    if source.as_bytes().get(member.separator) == Some(&b',') {
        member.key.start..member.separator + 1
    } else {
        member.previous_separator.unwrap_or(member.key.start)..member.value.end
    }
}

fn locate(source: &str) -> Result<(Option<Member>, usize, bool), String> {
    let mut offset = whitespace(source, 0) + 1;
    let mut previous = None;
    let mut found = None;
    let mut last_value = None;
    loop {
        let start = whitespace(source, offset);
        if source.as_bytes().get(start) == Some(&b'}') {
            return Ok((found, last_value.unwrap_or(start), last_value.is_some()));
        }
        let (key, end) = decode::<String>(source, start)?;
        let value_start = whitespace(source, whitespace(source, end) + 1);
        let (_, value_end) = decode::<serde::de::IgnoredAny>(source, value_start)?;
        last_value = Some(value_end);
        let separator = whitespace(source, value_end);
        if key == GROUP {
            if found.is_some() {
                return Err("duplicate skill-issue hook group".into());
            }
            found = Some(Member {
                key: start..end,
                value: value_start..value_end,
                separator,
                previous_separator: previous,
            });
        }
        let Some(&next) = source.as_bytes().get(separator) else {
            return Err("incomplete JSON object".into());
        };
        if next == b'}' {
            return Ok((found, value_end, true));
        }
        if next != b',' {
            return Err("expected `,` or `}` in JSON object".into());
        }
        previous = Some(separator);
        offset = separator + 1;
    }
}

fn decode<T: DeserializeOwned>(source: &str, at: usize) -> Result<(T, usize), String> {
    let mut stream = serde_json::Deserializer::from_str(&source[at..]).into_iter::<T>();
    let value = stream
        .next()
        .ok_or("incomplete JSON member")?
        .map_err(|error| error.to_string())?;
    Ok((value, at + stream.byte_offset()))
}

fn whitespace(source: &str, at: usize) -> usize {
    at + source.as_bytes()[at..]
        .iter()
        .take_while(|byte| byte.is_ascii_whitespace())
        .count()
}

fn group_text(value: &Value) -> Result<String, String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    Ok(text.replace('\n', "\n  "))
}

fn splice(source: &str, range: Range<usize>, replacement: &str) -> String {
    format!(
        "{}{replacement}{}",
        &source[..range.start],
        &source[range.end..]
    )
}
