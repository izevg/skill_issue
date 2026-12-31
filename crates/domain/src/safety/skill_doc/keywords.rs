//! Surgical frontmatter `keywords` edit planning and advisory facet parsing.

use std::collections::BTreeSet;

use super::{ParsedFrontmatter, SkillIssueCode, YamlValue, yaml_quote};

/// Maximum number of frontmatter keywords permitted by guarded repair.
pub const MAX_KEYWORDS: usize = 64;
/// Maximum Unicode scalar values per frontmatter keyword.
pub const MAX_KEYWORD_CHARS: usize = 64;
/// Maximum number of advisory roles attached to one skill.
pub const MAX_ROLES_PER_ENTRY: usize = 8;
/// Maximum Unicode scalar values per advisory role label.
pub const MAX_ROLE_CHARS: usize = 48;
/// Maximum Unicode scalar values per advisory domain label.
pub const MAX_DOMAIN_CHARS: usize = 64;

/// Explicit operator-supplied author frontmatter `keywords` edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeywordEdit {
    /// Append new keywords to existing frontmatter keywords (case-insensitive dedup).
    Add(Vec<String>),
    /// Replace frontmatter keywords with the exact supplied list (case-insensitive dedup).
    Set(Vec<String>),
}

fn valid_label(text: &str, max_chars: usize) -> bool {
    let len = text.chars().count();
    len > 0 && len <= max_chars && !text.chars().any(char::is_control)
}

/// Normalizes an optional advisory domain label (open vocabulary, bounded length, no control chars).
pub fn normalize_domain(raw: Option<&str>) -> Option<Option<String>> {
    let Some(value) = raw else {
        return Some(None);
    };
    let trimmed = value.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Some(None);
    }
    valid_label(&trimmed, MAX_DOMAIN_CHARS).then_some(Some(trimmed))
}

/// Normalizes multi-valued advisory roles (trimmed, lowercased, deduplicated, bounded).
pub fn normalize_roles(raw: &[String]) -> Option<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim().to_ascii_lowercase();
        if !valid_label(&trimmed, MAX_ROLE_CHARS) {
            return None;
        }
        if seen.insert(trimmed.clone()) {
            out.push(trimmed);
            if out.len() > MAX_ROLES_PER_ENTRY {
                return None;
            }
        }
    }
    Some(out)
}

/// Validates and deduplicates operator-supplied frontmatter keywords.
pub fn normalize_keywords(items: &[String]) -> Result<Vec<String>, SkillIssueCode> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if !valid_label(trimmed, MAX_KEYWORD_CHARS) {
            return Err(SkillIssueCode::InvalidFrontmatter);
        }
        if seen.insert(trimmed.to_lowercase()) {
            out.push(trimmed.to_owned());
            if out.len() > MAX_KEYWORDS {
                return Err(SkillIssueCode::InvalidFrontmatter);
            }
        }
    }
    Ok(out)
}

/// Computes the target frontmatter keyword list for an explicit `KeywordEdit`.
pub fn merge_keywords(
    existing: &[String],
    edit: &KeywordEdit,
) -> Result<Vec<String>, SkillIssueCode> {
    match edit {
        KeywordEdit::Add(additions) => {
            if additions.is_empty() {
                return Err(SkillIssueCode::InvalidFrontmatter);
            }
            let mut combined = existing.to_vec();
            combined.extend(additions.iter().cloned());
            normalize_keywords(&combined)
        }
        KeywordEdit::Set(replacement) => normalize_keywords(replacement),
    }
}

/// Formats a normalized keyword list as a quoted YAML inline sequence.
pub fn format_keywords_value(keywords: &[String]) -> String {
    let quoted: Vec<String> = keywords.iter().map(|kw| yaml_quote(kw)).collect();
    format!("[{}]", quoted.join(", "))
}

fn read_role_values(value: &YamlValue) -> Option<Vec<String>> {
    match value {
        YamlValue::Str(text) => Some(vec![text.clone()]),
        YamlValue::Seq(items) => items
            .iter()
            .map(|item| match item {
                YamlValue::Str(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

fn parse_roles_facet(parsed: &ParsedFrontmatter, warnings: &mut Vec<String>) -> Vec<String> {
    let mut raw_roles = Vec::new();
    for key in ["role", "roles"] {
        if let Some(value) = parsed.fields.get(key) {
            let Some(values) = read_role_values(value) else {
                warnings.push("ignoring non-string advisory role/roles frontmatter".into());
                return Vec::new();
            };
            raw_roles.extend(values);
        }
    }
    match normalize_roles(&raw_roles) {
        Some(valid) => valid,
        None => {
            warnings.push("ignoring invalid or oversized advisory role/roles frontmatter".into());
            Vec::new()
        }
    }
}

fn parse_domain_facet(parsed: &ParsedFrontmatter, warnings: &mut Vec<String>) -> Option<String> {
    match parsed.fields.get("domain") {
        None => None,
        Some(YamlValue::Str(text)) => match normalize_domain(Some(text.as_str())) {
            Some(valid) => valid,
            None => {
                warnings.push("ignoring invalid or oversized advisory domain frontmatter".into());
                None
            }
        },
        Some(_) => {
            warnings.push("ignoring non-string advisory domain frontmatter".into());
            None
        }
    }
}

/// Extracts optional advisory `role`/`roles` and `domain` fields without touching `tags`.
///
/// Invalid or oversized optional facets are isolated as non-fatal warnings and ignored
/// so they never emit `INVALID_FRONTMATTER` or evict a valid skill.
pub fn parse_advisory_facets(
    parsed: &ParsedFrontmatter,
) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut warnings = Vec::new();
    let roles = parse_roles_facet(parsed, &mut warnings);
    let domain = parse_domain_facet(parsed, &mut warnings);
    (roles, domain, warnings)
}
