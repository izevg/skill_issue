use std::collections::BTreeSet;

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
    let mut diagnostics = Vec::new();
    let mut fence: Option<char> = None;
    for line in body.lines() {
        if let Some(marker) = fence_marker(line.trim_start()) {
            fence = toggle_fence(fence, marker);
            continue;
        }
        if fence.is_none() {
            collect_line_refs(line, existing_rel_paths, &mut seen, &mut diagnostics);
        }
    }
    diagnostics
}

fn toggle_fence(active: Option<char>, marker: char) -> Option<char> {
    match active {
        Some(current) if current == marker => None,
        Some(current) => Some(current),
        None => Some(marker),
    }
}

fn collect_line_refs(
    line: &str,
    existing: &BTreeSet<&str>,
    seen: &mut BTreeSet<String>,
    diagnostics: &mut Vec<SkillDiagnostic>,
) {
    for raw_target in line_link_targets(line) {
        let Some(rel) = normalize_local_target(raw_target) else {
            continue;
        };
        if rel != "SKILL.md" && !existing.contains(rel.as_str()) && seen.insert(rel.clone()) {
            diagnostics.push(SkillDiagnostic {
                code: SkillIssueCode::ResourceMissingRef,
                severity: SkillIssueSeverity::Warning,
                message: format!("referenced resource '{rel}' does not exist"),
            });
        }
    }
}

fn fence_marker(trimmed: &str) -> Option<char> {
    if trimmed.starts_with("```") {
        Some('`')
    } else if trimmed.starts_with("~~~") {
        Some('~')
    } else {
        None
    }
}

fn line_link_targets(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut in_code = false;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            in_code = !in_code;
            i += 1;
            continue;
        }
        if in_code || bytes[i] != b']' || bytes.get(i + 1) != Some(&b'(') {
            i += 1;
            continue;
        }
        let start = i + 2;
        if let Some(len) = find_closing_paren(&bytes[start..]) {
            out.push(&line[start..start + len]);
            i = start + len + 1;
        } else {
            i = start;
        }
    }
    out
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
