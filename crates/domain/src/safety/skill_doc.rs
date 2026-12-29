//! Strict `SKILL.md` YAML frontmatter parser, validator, and surgical span repair.

mod yaml;

use std::collections::BTreeMap;
use std::ops::Range;

pub use yaml::YamlValue;

/// Typed top-level mapping from a YAML parser.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedFrontmatter {
    /// Metadata entries with unique string keys.
    pub fields: BTreeMap<String, YamlValue>,
}

type ParseError = (SkillIssueCode, &'static str);

const INVALID_YAML: ParseError = (
    SkillIssueCode::InvalidFrontmatter,
    "invalid or unsupported YAML frontmatter",
);
const DUPLICATE_KEY: ParseError = (SkillIssueCode::DuplicateKey, "duplicate frontmatter key");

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

fn string_field(value: &YamlValue) -> Result<String, SkillIssueCode> {
    match value {
        YamlValue::Str(text) => Ok(text.clone()),
        _ => Err(SkillIssueCode::InvalidFrontmatter),
    }
}

fn string_list(value: &YamlValue) -> Result<Vec<String>, SkillIssueCode> {
    let YamlValue::Seq(items) = value else {
        return Err(SkillIssueCode::InvalidFrontmatter);
    };
    items.iter().map(string_field).collect()
}

fn metadata_conflicts(parsed: &ParsedFrontmatter) -> Result<Vec<String>, SkillIssueCode> {
    let Some(YamlValue::Map(metadata)) = parsed.fields.get("metadata") else {
        return Ok(Vec::new());
    };
    let mut conflicts = Vec::new();
    for key in ["conflicts", "conflicts_with"] {
        let Some(value) = metadata.get(key) else {
            continue;
        };
        match value {
            YamlValue::Str(value) => extend_conflicts(&mut conflicts, value.split(',')),
            value => extend_conflicts(
                &mut conflicts,
                string_list(value)?.iter().map(String::as_str),
            ),
        }
    }
    Ok(conflicts)
}

fn extend_conflicts<'a>(conflicts: &mut Vec<String>, values: impl Iterator<Item = &'a str>) {
    conflicts.extend(
        values
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned),
    );
}

/// Validates known metadata fields from the domain subset or a full YAML parser.
pub fn validate_parsed_frontmatter(
    parsed: &ParsedFrontmatter,
) -> Result<SkillFrontmatter, SkillIssueCode> {
    let field = |key| parsed.fields.get(key).map(string_field).transpose();
    Ok(SkillFrontmatter {
        id: field("id")?,
        name: field("name")?,
        description: field("description")?,
        version: field("version")?,
        keywords: list_field(parsed, "keywords")?,
        tags: list_field(parsed, "tags")?,
        requires: list_field(parsed, "requires")?,
        conflicts_with: read_conflicts(parsed)?,
    })
}

fn list_field(parsed: &ParsedFrontmatter, key: &str) -> Result<Vec<String>, SkillIssueCode> {
    parsed
        .fields
        .get(key)
        .map_or_else(|| Ok(Vec::new()), string_list)
}

fn read_conflicts(parsed: &ParsedFrontmatter) -> Result<Vec<String>, SkillIssueCode> {
    let mut conflicts = list_field(parsed, "conflicts_with")?;
    conflicts.extend(list_field(parsed, "conflicts")?);
    conflicts.extend(metadata_conflicts(parsed)?);
    Ok(conflicts)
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
    let mut offset = 0;
    let mut mixed_nl = false;
    for chunk in after_open.split_inclusive('\n') {
        if chunk.ends_with('\n') {
            mixed_nl |= chunk.ends_with("\r\n") != (nl == "\r\n");
        }
        let line = chunk
            .strip_suffix("\r\n")
            .or_else(|| chunk.strip_suffix('\n'))
            .unwrap_or(chunk);
        if line == "---" || line == "..." {
            return Some(FrontmatterSpan {
                fm_text: &after_open[..offset],
                close_and_body: &after_open[offset..],
                nl,
                mixed_nl,
            });
        }
        offset += chunk.len();
    }
    None
}

fn yaml_quote(value: &str) -> String {
    let mut escaped = String::new();
    for ch in value.chars() {
        match ch {
            '\\' | '"' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            ch if ch.is_control() => escaped.push_str(&format!("\\U{:08X}", u32::from(ch))),
            ch => escaped.push(ch),
        }
    }
    format!("\"{escaped}\"")
}

type ValueSpans = BTreeMap<String, Range<usize>>;

fn surgical_repair(
    span: &FrontmatterSpan<'_>,
    fm: &SkillFrontmatter,
    dir_slug: &str,
    spans: &ValueSpans,
) -> String {
    let mut frontmatter = span.fm_text.to_string();
    let mut replacements = Vec::new();
    for (key, old, replacement) in [
        ("name", fm.name.as_deref(), yaml_quote(dir_slug)),
        ("description", fm.description.as_deref(), yaml_quote("")),
    ] {
        if old.is_none_or(|text| text.trim().is_empty()) {
            if let Some(range) = spans.get(key) {
                replacements.push((range.clone(), replacement));
            } else {
                frontmatter.push_str(&format!("{key}: {replacement}{}", span.nl));
            }
        }
    }
    replacements.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    for (range, value) in replacements {
        frontmatter.replace_range(range, &value);
    }
    format!("---{}{frontmatter}{}", span.nl, span.close_and_body)
}

fn check_repair(repair: &str) -> Result<(), ParseError> {
    let span = split_frontmatter(repair)
        .filter(|span| !span.mixed_nl)
        .ok_or(INVALID_YAML)?;
    let (parsed, _) = yaml::parse(span.fm_text)?;
    validate_parsed_frontmatter(&parsed)
        .map_err(|code| (code, "proposed repair has an invalid field type"))?;
    Ok(())
}

fn offer_repair(report: &mut SkillValidationReport, repair: String) {
    match check_repair(&repair) {
        Ok(()) => report.proposed_repair = Some(repair),
        Err((code, message)) => push_diag(
            &mut report.diagnostics,
            code,
            SkillIssueSeverity::Warning,
            message,
        ),
    }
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
) -> SkillValidationReport {
    SkillValidationReport {
        frontmatter: None,
        resolved_id: dir_slug.to_string(),
        diagnostics: vec![SkillDiagnostic {
            code,
            severity: SkillIssueSeverity::Error,
            message: msg.to_string(),
        }],
        proposed_repair: None,
        manual_resolution_required: manual,
        recommendable: false,
    }
}

fn missing_frontmatter(raw: &str, dir_slug: &str) -> SkillValidationReport {
    let nl = raw
        .find('\n')
        .filter(|&i| raw[..i].ends_with('\r'))
        .map_or("\n", |_| "\r\n");
    let repair = format!(
        "---{nl}name: {}{nl}description: \"\"{nl}---{nl}{raw}",
        yaml_quote(dir_slug)
    );
    let mut report = error_report(
        dir_slug,
        SkillIssueCode::InvalidFrontmatter,
        "missing or unterminated YAML frontmatter delimiters",
        false,
    );
    offer_repair(&mut report, repair);
    report
}

/// Strictly parses and validates `SKILL.md` contents without mutating any files.
pub fn parse_and_validate_skill_md(raw: &str, dir_slug: &str) -> SkillValidationReport {
    let Some(span) = split_frontmatter(raw) else {
        return missing_frontmatter(raw, dir_slug);
    };
    if span.mixed_nl {
        return error_report(
            dir_slug,
            SkillIssueCode::MixedLineEndings,
            "frontmatter mixes LF and CRLF line endings; manual resolution required",
            true,
        );
    }
    let (parsed, spans) = match yaml::parse(span.fm_text) {
        Ok(parsed) => parsed,
        Err((code, msg)) => return error_report(dir_slug, code, msg, false),
    };
    let fm = match validate_parsed_frontmatter(&parsed) {
        Ok(fields) => fields,
        Err(code) => {
            return error_report(dir_slug, code, "invalid type for skill field", false);
        }
    };
    let resolved_id = fm.id.as_deref().unwrap_or(dir_slug).to_string();
    let mut diagnostics = Vec::new();
    let (needs_repair, desc_present) =
        validate_fields(&fm, &resolved_id, raw.len(), &mut diagnostics);
    let has_error = diagnostics
        .iter()
        .any(|d| d.severity == SkillIssueSeverity::Error);
    let mut report = SkillValidationReport {
        frontmatter: None,
        resolved_id,
        diagnostics,
        proposed_repair: None,
        manual_resolution_required: false,
        recommendable: !has_error && desc_present,
    };
    if needs_repair {
        let repair = surgical_repair(&span, &fm, dir_slug, &spans);
        if repair != raw {
            offer_repair(&mut report, repair);
        }
    }
    report.frontmatter = Some(fm);
    report
}
