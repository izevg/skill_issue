use std::collections::{BTreeMap, BTreeSet};

use super::{SkillDiagnostic, SkillIssueCode, SkillIssueSeverity};

fn format_normalized_path(parts: &[&str], trailing_slash: bool) -> Option<String> {
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    Some(if trailing_slash {
        format!("{joined}/")
    } else {
        joined
    })
}

/// Resolves a normalized local markdown target relative to `skill_rel_path` inside the trusted root.
///
/// Preserves a trailing `/` for directory targets. Returns `None` when the target steps
/// above the trusted root or resolves to the root itself.
pub fn resolve_root_relative_target(skill_rel_path: &str, target: &str) -> Option<String> {
    let trailing_slash = target.ends_with('/');
    let skill_dir = skill_rel_path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut parts: Vec<&str> = Vec::new();
    for segment in skill_dir.split('/').chain(target.split('/')) {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    format_normalized_path(&parts, trailing_slash)
}

fn existing_directories<'a>(existing_rel_paths: &BTreeSet<&'a str>) -> BTreeSet<&'a str> {
    let mut dirs = BTreeSet::new();
    for path in existing_rel_paths {
        for (idx, _) in path.match_indices('/') {
            dirs.insert(&path[..idx]);
        }
    }
    dirs
}

fn is_resolved_target(
    rel: &str,
    skill_rel_path: &str,
    existing_rel_paths: &BTreeSet<&str>,
    existing_dirs: &BTreeSet<&str>,
    root_contains: &mut impl FnMut(&str) -> bool,
) -> bool {
    if let Some(dir) = rel.strip_suffix('/') {
        if existing_dirs.contains(dir) {
            return true;
        }
    } else if rel == "SKILL.md" || existing_rel_paths.contains(rel) || existing_dirs.contains(rel) {
        return true;
    }
    resolve_root_relative_target(skill_rel_path, rel)
        .as_deref()
        .is_some_and(root_contains)
}

/// Finds unresolved relative markdown links in `body` against discovered skill `resources`.
pub fn find_missing_resource_refs(
    raw_markdown: &str,
    existing_rel_paths: &BTreeSet<&str>,
) -> Vec<SkillDiagnostic> {
    find_missing_resource_refs_in_root(raw_markdown, "", existing_rel_paths, |_| false)
}

/// Finds unresolved relative markdown links against intra-skill resources and the trusted root.
pub fn find_missing_resource_refs_in_root(
    raw_markdown: &str,
    skill_rel_path: &str,
    existing_rel_paths: &BTreeSet<&str>,
    mut root_contains: impl FnMut(&str) -> bool,
) -> Vec<SkillDiagnostic> {
    let body = super::frontmatter_text(raw_markdown)
        .and_then(|fm| raw_markdown.strip_prefix(fm))
        .unwrap_or_else(|| {
            raw_markdown
                .strip_prefix('\u{feff}')
                .unwrap_or(raw_markdown)
        });
    let existing_dirs = existing_directories(existing_rel_paths);
    let mut seen = BTreeSet::new();
    let (prose, definitions) = split_definitions(body);
    link_targets(&prose, &definitions)
        .into_iter()
        .filter_map(normalize_local_target)
        .filter(|rel| {
            !is_resolved_target(
                rel,
                skill_rel_path,
                existing_rel_paths,
                &existing_dirs,
                &mut root_contains,
            )
        })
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
    let mut out = Vec::new();
    let mut openings = Vec::new();
    let mut skip_before = 0;
    for (i, ch) in prose.char_indices() {
        if i < skip_before {
            continue;
        }
        match ch {
            '\\' => skip_before = i + 2,
            '`' => skip_before = i + code_span_len(&prose[i..]),
            '[' => openings.push(i + 1),
            ']' => {
                if let Some(start) = openings.pop()
                    && let Some((target, consumed)) =
                        destination(&prose[start..i], &prose[i + 1..], definitions)
                {
                    out.push(target);
                    skip_before = i + 1 + consumed;
                }
            }
            _ => {}
        }
    }
    out
}

fn code_span_len(text: &str) -> usize {
    let mut rest = text.trim_start_matches('`');
    let run = text.len() - rest.len();
    while let Some((_, candidate)) = rest.split_once('`') {
        rest = candidate.trim_start_matches('`');
        if candidate.len() - rest.len() + 1 == run {
            return text.len() - rest.len();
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
    let trailing_slash = path.ends_with('/');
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
    format_normalized_path(&parts, trailing_slash)
}
