use std::collections::{BTreeMap, BTreeSet};

use super::{SkillDiagnostic, SkillIssueCode, SkillIssueSeverity};

/// Finds unresolved relative markdown links in `body` against discovered skill `resources`.
pub fn find_missing_resource_refs(
    raw_markdown: &str,
    existing_rel_paths: &BTreeSet<&str>,
) -> Vec<SkillDiagnostic> {
    let body = super::frontmatter_text(raw_markdown)
        .and_then(|fm| raw_markdown.strip_prefix(fm))
        .unwrap_or(raw_markdown);
    let mut seen = BTreeSet::new();
    let (prose, definitions) = split_definitions(body);
    link_targets(&prose, &definitions)
        .into_iter()
        .filter_map(normalize_local_target)
        .filter(|rel| rel != "SKILL.md" && !existing_rel_paths.contains(rel.as_str()))
        .filter(|rel| seen.insert(rel.clone()))
        .map(|rel| SkillDiagnostic {
            code: SkillIssueCode::ResourceMissingRef,
            severity: SkillIssueSeverity::Warning,
            message: format!("referenced resource '{rel}' does not exist"),
        })
        .collect()
}

fn label_key(label: &str) -> Option<String> {
    if label.chars().take(1000).count() > 999 || label.contains(['[', ']']) {
        return None;
    }
    let key = label.split_whitespace().collect::<Vec<_>>().join(" ");
    (!key.is_empty()).then(|| key.to_uppercase().to_lowercase())
}

fn split_definitions(body: &str) -> (String, BTreeMap<String, &str>) {
    let mut prose = String::new();
    let mut definitions = BTreeMap::new();
    let mut fence: Option<&str> = None;
    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some(marker) = fence {
            if fence_marker(trimmed)
                .is_some_and(|run| run.starts_with(marker) && run == trimmed.trim_end())
            {
                fence = None;
            }
            continue;
        }
        fence = fence_marker(trimmed);
        if fence.is_some() {
            prose.push('\n');
            continue;
        }
        if let Some((id, target)) = definition(trimmed) {
            let target = if target.is_empty() {
                lines.next().unwrap_or_default().trim()
            } else {
                target
            };
            definitions.entry(id).or_insert(target);
        } else {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    (prose, definitions)
}

fn definition(line: &str) -> Option<(String, &str)> {
    let (label, target) = line.strip_prefix('[')?.split_once("]:")?;
    Some((label_key(label)?, target.trim()))
}

fn fence_marker(trimmed: &str) -> Option<&str> {
    let first = trimmed.chars().next()?;
    if !matches!(first, '`' | '~') {
        return None;
    }
    let len = trimmed.len() - trimmed.trim_start_matches(first).len();
    (len >= 3 && (first == '~' || !trimmed[len..].contains('`'))).then(|| &trimmed[..len])
}

fn link_targets<'a>(prose: &'a str, definitions: &BTreeMap<String, &'a str>) -> Vec<&'a str> {
    let bytes = prose.as_bytes();
    let mut out = Vec::new();
    let mut openings = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'`' => i += code_span_len(&prose[i..]) - 1,
            b'[' => openings.push(i + 1),
            b']' => {
                if let Some(start) = openings.pop()
                    && let Some((target, consumed)) =
                        destination(&prose[start..i], &prose[i + 1..], definitions)
                {
                    out.push(target);
                    i += consumed;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

fn code_span_len(text: &str) -> usize {
    let run = text.len() - text.trim_start_matches('`').len();
    let mut offset = run;
    while let Some(index) = text[offset..].find('`') {
        let start = offset + index;
        offset = text.len() - text[start..].trim_start_matches('`').len();
        if offset - start == run {
            return offset;
        }
    }
    run
}

fn destination<'a>(
    text: &str,
    suffix: &'a str,
    definitions: &BTreeMap<String, &'a str>,
) -> Option<(&'a str, usize)> {
    if let Some(rest) = suffix.strip_prefix('(')
        && let Some(end) = find_closing_paren(rest.as_bytes())
    {
        return Some((&rest[..end], end + 2));
    }
    let (label, len) = match suffix.strip_prefix('[').and_then(|s| s.split_once(']')) {
        Some(("", _)) => (text, 2),
        Some((id, _)) => (id, id.len() + 2),
        None => (text, 0),
    };
    Some((*definitions.get(&label_key(label)?)?, len))
}

fn find_closing_paren(slice: &[u8]) -> Option<usize> {
    let mut depth = 0_usize;
    for (idx, &byte) in slice.iter().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' if depth == 0 => return Some(idx),
            b')' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn normalize_local_target(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unwrapped = if let Some(rest) = trimmed.strip_prefix('<') {
        rest.split_once('>').map_or(trimmed, |(inner, _)| inner)
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    let clean = unwrapped.split(['#', '?']).next().unwrap_or("").trim();
    if clean.is_empty() || clean.starts_with('/') || has_uri_scheme(clean) {
        return None;
    }
    normalize_segments(clean)
}

fn has_uri_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    !scheme.is_empty()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn normalize_segments(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Some(path.to_owned());
                }
            }
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}
