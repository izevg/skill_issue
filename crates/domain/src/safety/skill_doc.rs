//! Strict `SKILL.md` YAML frontmatter parser, validator, and surgical span repair.

use std::collections::BTreeSet;

/// Recommended maximum description length in Unicode scalar values.
pub const MAX_DESCRIPTION_CHARS: usize = 600;
/// Maximum UTF-8 byte prefix indexed for FTS5 body search.
pub const MAX_INDEXED_BODY_BYTES: usize = 256 * 1024;

/// Severity of a library validation diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillIssueSeverity {
    /// Excludes the skill from recommendations.
    Error,
    /// Keeps the skill indexed with a warning.
    Warning,
}

/// Canonical diagnostic codes from `skill-library-governance.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillIssueCode {
    /// Missing/invalid delimiters, unclosed quote, bad indentation, or type mismatch.
    InvalidFrontmatter,
    /// Duplicate key inside frontmatter.
    DuplicateKey,
    /// Missing `name` field.
    MissingName,
    /// Missing or blank `description`.
    MissingDescription,
    /// Description exceeds 600 characters.
    DescriptionTooLong,
    /// Invalid `skill_id` syntax.
    InvalidSkillId,
    /// Missing `keywords` list.
    MissingKeywords,
    /// Body exceeds 256 KiB.
    OversizedBody,
    /// Mixed LF/CRLF line endings inside frontmatter (requires manual resolution).
    MixedLineEndings,
}

/// Single structured validation diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDiagnostic {
    /// Diagnostic code.
    pub code: SkillIssueCode,
    /// Error or warning severity.
    pub severity: SkillIssueSeverity,
    /// Human-readable English diagnostic message.
    pub message: String,
}

/// Parsed frontmatter metadata for a skill document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillFrontmatter {
    /// Optional explicit `id`.
    pub id: Option<String>,
    /// Human/canonical skill name.
    pub name: Option<String>,
    /// Trigger scope description.
    pub description: Option<String>,
    /// Optional informational version string.
    pub version: Option<String>,
    /// Cross-lingual keywords.
    pub keywords: Vec<String>,
    /// Grouping tags.
    pub tags: Vec<String>,
    /// Direct prerequisite skill IDs.
    pub requires: Vec<String>,
    /// Mutually exclusive skill IDs.
    pub conflicts_with: Vec<String>,
}

/// Validation result including an optional surgical frontmatter repair patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillValidationReport {
    /// Parsed frontmatter when valid delimiters and syntax were present.
    pub frontmatter: Option<SkillFrontmatter>,
    /// Resolved stable skill identifier.
    pub resolved_id: String,
    /// Emitted diagnostics in detection order.
    pub diagnostics: Vec<SkillDiagnostic>,
    /// Optional surgical replacement preserving existing keys, comments, and body bytes.
    pub proposed_repair: Option<String>,
    /// True when mixed line endings block automatic repair proposal.
    pub manual_resolution_required: bool,
    /// True when the skill is eligible for semantic recommendation.
    pub recommendable: bool,
}

fn push_diag(
    diags: &mut Vec<SkillDiagnostic>,
    code: SkillIssueCode,
    severity: SkillIssueSeverity,
    message: &str,
) {
    diags.push(SkillDiagnostic {
        code,
        severity,
        message: message.to_string(),
    });
}

/// Validates a `skill_id` against `[a-z0-9][a-z0-9._-]{0,127}`.
pub fn is_valid_skill_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    first_ok
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

fn parse_scalar(value: &str) -> Result<String, &'static str> {
    let t = value.trim();
    if t.starts_with('[') || t.starts_with('{') {
        return Err("expected string scalar, found collection");
    }
    if let Some(rest) = t.strip_prefix('"') {
        return rest
            .strip_suffix('"')
            .map(str::to_string)
            .ok_or("unclosed double quote in frontmatter");
    }
    if let Some(rest) = t.strip_prefix('\'') {
        return rest
            .strip_suffix('\'')
            .map(str::to_string)
            .ok_or("unclosed single quote in frontmatter");
    }
    Ok(t.to_string())
}

fn parse_inline_list(value: &str) -> Result<Vec<String>, &'static str> {
    let t = value.trim();
    let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Err("expected sequence for list field");
    };
    let mut out = Vec::new();
    for raw in inner.split(',') {
        let item = raw.trim();
        if !item.is_empty() {
            out.push(parse_scalar(item)?);
        }
    }
    Ok(out)
}

struct FrontmatterSpan<'a> {
    fm_text: &'a str,
    close_and_body: &'a str,
    nl: &'a str,
    mixed_nl: bool,
}

fn split_frontmatter(raw: &str) -> Option<FrontmatterSpan<'_>> {
    let (after_open, nl) = raw
        .strip_prefix("---\r\n")
        .map(|rest| (rest, "\r\n"))
        .or_else(|| raw.strip_prefix("---\n").map(|rest| (rest, "\n")))?;
    let mut offset = 0_usize;
    for chunk in after_open.split_inclusive('\n') {
        let stripped = chunk.trim_end_matches(['\r', '\n']);
        if stripped == "---" || stripped == "..." {
            let fm_text = &after_open[..offset];
            let mixed_nl = fm_text.contains("\r\n") && fm_text.replace("\r\n", "").contains('\n');
            return Some(FrontmatterSpan {
                fm_text,
                close_and_body: &after_open[offset..],
                nl,
                mixed_nl,
            });
        }
        offset += chunk.len();
    }
    let tail = &after_open[offset..];
    (tail == "---" || tail == "...").then_some(FrontmatterSpan {
        fm_text: &after_open[..offset],
        close_and_body: tail,
        nl,
        mixed_nl: false,
    })
}

fn apply_list_field(fm: &mut SkillFrontmatter, key: &str, items: Vec<String>) {
    match key {
        "keywords" => fm.keywords = items,
        "tags" => fm.tags = items,
        "requires" => fm.requires = items,
        "conflicts_with" => fm.conflicts_with = items,
        _ => {}
    }
}

fn apply_scalar_field(fm: &mut SkillFrontmatter, key: &str, val: &str) -> Result<(), &'static str> {
    let scalar = parse_scalar(val)?;
    let opt = (!scalar.is_empty()).then_some(scalar);
    match key {
        "id" => fm.id = opt,
        "name" => fm.name = opt,
        "description" => fm.description = opt,
        "version" => fm.version = opt,
        _ => {}
    }
    Ok(())
}

fn push_list_item(fm: &mut SkillFrontmatter, active: Option<&str>, item: String) {
    match active {
        Some("keywords") => fm.keywords.push(item),
        Some("tags") => fm.tags.push(item),
        Some("requires") => fm.requires.push(item),
        Some("conflicts_with") => fm.conflicts_with.push(item),
        _ => {}
    }
}

fn parse_kv_line(
    line: &str,
    fm: &mut SkillFrontmatter,
    seen_keys: &mut BTreeSet<String>,
) -> Result<Option<String>, (SkillIssueCode, &'static str)> {
    let Some((k, v)) = line.split_once(':') else {
        return Err((SkillIssueCode::InvalidFrontmatter, "line missing colon"));
    };
    let (key, val) = (k.trim(), v.trim());
    if key.is_empty() || !seen_keys.insert(key.to_string()) {
        return Err((SkillIssueCode::DuplicateKey, "duplicate or empty key"));
    }
    let is_list = matches!(key, "keywords" | "tags" | "requires" | "conflicts_with");
    if is_list {
        if val.is_empty() {
            return Ok(Some(key.to_string()));
        }
        let items = parse_inline_list(val).map_err(|m| (SkillIssueCode::InvalidFrontmatter, m))?;
        apply_list_field(fm, key, items);
        return Ok(None);
    }
    apply_scalar_field(fm, key, val).map_err(|m| (SkillIssueCode::InvalidFrontmatter, m))?;
    Ok(None)
}

fn parse_fm_fields(fm_text: &str) -> Result<SkillFrontmatter, (SkillIssueCode, &'static str)> {
    let mut fm = SkillFrontmatter::default();
    let mut seen_keys = BTreeSet::new();
    let mut active_list: Option<String> = None;
    for raw_line in fm_text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            if active_list.is_none() {
                return Err((SkillIssueCode::InvalidFrontmatter, "unexpected list item"));
            }
            let val = parse_scalar(item).map_err(|m| (SkillIssueCode::InvalidFrontmatter, m))?;
            if !val.is_empty() {
                push_list_item(&mut fm, active_list.as_deref(), val);
            }
            continue;
        }
        active_list = parse_kv_line(trimmed, &mut fm, &mut seen_keys)?;
    }
    Ok(fm)
}

fn yaml_quote(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Surgically appends only missing `name`/`description` lines before the closing delimiter,
/// preserving existing `id`, custom fields, comments, body bytes, and line terminators.
fn surgical_repair(span: &FrontmatterSpan<'_>, fm: &SkillFrontmatter, dir_slug: &str) -> String {
    let mut additions = String::new();
    if fm.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
        additions.push_str(&format!("name: {}{}", yaml_quote(dir_slug), span.nl));
    }
    if fm
        .description
        .as_deref()
        .is_none_or(|d| d.trim().is_empty())
    {
        additions.push_str(&format!("description: \"\"{}", span.nl));
    }
    format!(
        "---{}{}{}{}",
        span.nl, span.fm_text, additions, span.close_and_body
    )
}

fn validate_fields(
    fm: &SkillFrontmatter,
    resolved_id: &str,
    raw_len: usize,
    diags: &mut Vec<SkillDiagnostic>,
) -> (bool, bool) {
    if !is_valid_skill_id(resolved_id) {
        push_diag(
            diags,
            SkillIssueCode::InvalidSkillId,
            SkillIssueSeverity::Error,
            "skill_id violates [a-z0-9][a-z0-9._-]{0,127}",
        );
    }
    let mut needs_repair = false;
    if fm.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
        needs_repair = true;
        push_diag(
            diags,
            SkillIssueCode::MissingName,
            SkillIssueSeverity::Warning,
            "missing name field; falling back to directory slug",
        );
    }
    let desc = fm.description.as_deref().unwrap_or("").trim();
    if desc.is_empty() {
        needs_repair = true;
        push_diag(
            diags,
            SkillIssueCode::MissingDescription,
            SkillIssueSeverity::Warning,
            "description is empty; excluded from semantic judging",
        );
    } else if desc.chars().count() > MAX_DESCRIPTION_CHARS {
        push_diag(
            diags,
            SkillIssueCode::DescriptionTooLong,
            SkillIssueSeverity::Warning,
            "description exceeds 600 characters",
        );
    }
    if fm.keywords.is_empty() {
        push_diag(
            diags,
            SkillIssueCode::MissingKeywords,
            SkillIssueSeverity::Warning,
            "missing keywords weakens cross-lingual recall",
        );
    }
    if raw_len > MAX_INDEXED_BODY_BYTES {
        push_diag(
            diags,
            SkillIssueCode::OversizedBody,
            SkillIssueSeverity::Warning,
            "SKILL.md exceeds 256 KiB indexing prefix",
        );
    }
    (needs_repair, !desc.is_empty())
}

fn error_report(
    dir_slug: &str,
    code: SkillIssueCode,
    msg: &str,
    manual: bool,
    repair: Option<String>,
) -> SkillValidationReport {
    SkillValidationReport {
        frontmatter: None,
        resolved_id: dir_slug.to_string(),
        diagnostics: vec![SkillDiagnostic {
            code,
            severity: SkillIssueSeverity::Error,
            message: msg.to_string(),
        }],
        proposed_repair: repair,
        manual_resolution_required: manual,
        recommendable: false,
    }
}

/// Strictly parses and validates `SKILL.md` contents without mutating any files.
pub fn parse_and_validate_skill_md(raw: &str, dir_slug: &str) -> SkillValidationReport {
    let Some(span) = split_frontmatter(raw) else {
        let repair = format!(
            "---\nname: {}\ndescription: \"\"\n---\n{raw}",
            yaml_quote(dir_slug)
        );
        return error_report(
            dir_slug,
            SkillIssueCode::InvalidFrontmatter,
            "missing or unterminated YAML frontmatter delimiters",
            false,
            Some(repair),
        );
    };
    if span.mixed_nl {
        return error_report(
            dir_slug,
            SkillIssueCode::MixedLineEndings,
            "frontmatter mixes LF and CRLF line endings; manual resolution required",
            true,
            None,
        );
    }
    let fm = match parse_fm_fields(span.fm_text) {
        Ok(parsed) => parsed,
        Err((code, msg)) => return error_report(dir_slug, code, msg, false, None),
    };
    let resolved_id = fm.id.as_deref().unwrap_or(dir_slug).to_string();
    let mut diagnostics = Vec::new();
    let (needs_repair, desc_present) =
        validate_fields(&fm, &resolved_id, raw.len(), &mut diagnostics);
    let has_error = diagnostics
        .iter()
        .any(|d| d.severity == SkillIssueSeverity::Error);
    let proposed_repair = needs_repair.then(|| surgical_repair(&span, &fm, dir_slug));
    SkillValidationReport {
        frontmatter: Some(fm),
        resolved_id,
        diagnostics,
        proposed_repair,
        manual_resolution_required: false,
        recommendable: !has_error && desc_present,
    }
}
