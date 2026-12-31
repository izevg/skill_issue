//! Strict `SKILL.md` YAML frontmatter parser, validator, and surgical span repair.

mod diagnostic;
mod keywords;
mod refs;
mod repair;
mod yaml;

use std::collections::BTreeMap;
use std::ops::Range;

use crate::identity::is_valid_slug;

pub use diagnostic::{SkillDiagnostic, SkillIssueCode, SkillIssueSeverity};
pub use keywords::{
    KeywordEdit, MAX_DOMAIN_CHARS, MAX_KEYWORD_CHARS, MAX_KEYWORDS, MAX_ROLE_CHARS,
    MAX_ROLES_PER_ENTRY, format_keywords_value, merge_keywords, normalize_domain,
    normalize_keywords, normalize_roles, parse_advisory_facets,
};
pub use refs::{
    find_missing_resource_refs, find_missing_resource_refs_in_root, resolve_root_relative_target,
};
use repair::{missing_frontmatter, offer_repair, surgical_repair};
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
    /// Optional multi-valued advisory roles (never written into `workflow` tag).
    pub roles: Vec<String>,
    /// Optional advisory domain label (open vocabulary).
    pub domain: Option<String>,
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
    is_valid_slug(id, 128)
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
    validate_parsed_with_facet_warnings(parsed).map(|(fm, _)| fm)
}

fn validate_parsed_with_facet_warnings(
    parsed: &ParsedFrontmatter,
) -> Result<(SkillFrontmatter, Vec<String>), SkillIssueCode> {
    let field = |key| parsed.fields.get(key).map(string_field).transpose();
    let (roles, domain, facet_warnings) = parse_advisory_facets(parsed);
    let fm = SkillFrontmatter {
        id: field("id")?,
        name: field("name")?,
        description: field("description")?,
        version: field("version")?,
        keywords: list_field(parsed, "keywords")?,
        tags: list_field(parsed, "tags")?,
        requires: list_field(parsed, "requires")?,
        conflicts_with: read_conflicts(parsed)?,
        roles,
        domain,
    };
    Ok((fm, facet_warnings))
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

pub(super) struct FrontmatterSpan<'a> {
    pub(super) fm_text: &'a str,
    pub(super) close_and_body: &'a str,
    pub(super) nl: &'a str,
    pub(super) mixed_nl: bool,
}

pub(super) fn split_frontmatter(raw: &str) -> Option<FrontmatterSpan<'_>> {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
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

/// Returns the complete frontmatter span including its delimiter lines.
pub fn frontmatter_text(raw: &str) -> Option<&str> {
    let bom_len = raw.len() - raw.strip_prefix('\u{feff}').unwrap_or(raw).len();
    let span = split_frontmatter(raw)?;
    let close_len = span
        .close_and_body
        .find('\n')
        .map_or(span.close_and_body.len(), |i| i + 1);
    Some(&raw[..bom_len + 3 + span.nl.len() + span.fm_text.len() + close_len])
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

pub(super) enum FieldSpan {
    Inline(Range<usize>),
    WholeLine(Range<usize>),
}

pub(super) type ValueSpans = BTreeMap<String, FieldSpan>;

fn validate_fields(
    fm: &SkillFrontmatter,
    resolved_id: &str,
    raw_len: usize,
    diags: &mut Vec<SkillDiagnostic>,
) -> (bool, bool) {
    if !is_valid_skill_id(fm.id.as_deref().unwrap_or(resolved_id)) {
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

pub(super) fn error_report(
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

/// Strictly parses and validates `SKILL.md` contents without mutating any files.
pub fn parse_and_validate_skill_md(raw: &str, dir_slug: &str) -> SkillValidationReport {
    plan_frontmatter_repair(raw, dir_slug, None)
}

struct CheckedFrontmatter {
    fm: SkillFrontmatter,
    spans: ValueSpans,
    target_keywords: Option<Vec<String>>,
    facet_warnings: Vec<String>,
}

fn parse_frontmatter_checked(
    span: &FrontmatterSpan<'_>,
    keyword_edit: Option<&KeywordEdit>,
) -> Result<CheckedFrontmatter, ParseError> {
    let (parsed, spans) = yaml::parse(span.fm_text)?;
    let (fm, facet_warnings) = validate_parsed_with_facet_warnings(&parsed)
        .map_err(|code| (code, "invalid type for skill field"))?;
    let target_keywords = keyword_edit
        .map(|edit| {
            merge_keywords(&fm.keywords, edit)
                .map_err(|code| (code, "invalid operator keyword edit"))
        })
        .transpose()?;
    Ok(CheckedFrontmatter {
        fm,
        spans,
        target_keywords,
        facet_warnings,
    })
}

fn attach_surgical_repair(
    report: &mut SkillValidationReport,
    raw: &str,
    dir_slug: &str,
    span: &FrontmatterSpan<'_>,
    checked: &CheckedFrontmatter,
    keyword_edit: Option<&KeywordEdit>,
) {
    let keyword_plan = keyword_edit.zip(checked.target_keywords.as_deref());
    match surgical_repair(span, &checked.fm, dir_slug, &checked.spans, keyword_plan) {
        Some(repair) if repair != raw => offer_repair(report, repair),
        Some(_) => {}
        None => {
            report.manual_resolution_required = true;
            push_diag(
                &mut report.diagnostics,
                SkillIssueCode::InvalidFrontmatter,
                SkillIssueSeverity::Warning,
                "keywords block cannot be edited without discarding YAML comments; manual resolution required",
            );
        }
    }
}

/// Parses, validates, and optionally plans a surgical `keywords` frontmatter repair.
///
/// Preserves existing keys, comments, line endings, and body bytes. Mixed line endings
/// or destructive comment removals return `manual_resolution_required = true` with no proposal.
pub fn plan_frontmatter_repair(
    raw: &str,
    dir_slug: &str,
    keyword_edit: Option<&KeywordEdit>,
) -> SkillValidationReport {
    let Some(span) = split_frontmatter(raw) else {
        return missing_frontmatter(raw, dir_slug, keyword_edit);
    };
    if span.mixed_nl {
        return error_report(
            dir_slug,
            SkillIssueCode::MixedLineEndings,
            "frontmatter mixes LF and CRLF line endings; manual resolution required",
            true,
        );
    }
    let checked = match parse_frontmatter_checked(&span, keyword_edit) {
        Ok(parsed) => parsed,
        Err((code, msg)) => return error_report(dir_slug, code, msg, false),
    };
    let resolved_id = checked
        .fm
        .id
        .as_deref()
        .filter(|id| is_valid_skill_id(id))
        .unwrap_or(dir_slug)
        .to_owned();
    let mut diagnostics: Vec<SkillDiagnostic> = checked
        .facet_warnings
        .iter()
        .map(|msg| SkillDiagnostic {
            code: SkillIssueCode::InvalidFacet,
            severity: SkillIssueSeverity::Warning,
            message: msg.clone(),
        })
        .collect();
    let (needs_repair, desc_present) =
        validate_fields(&checked.fm, &resolved_id, raw.len(), &mut diagnostics);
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
    if needs_repair || keyword_edit.is_some() {
        attach_surgical_repair(&mut report, raw, dir_slug, &span, &checked, keyword_edit);
    }
    report.frontmatter = Some(checked.fm);
    report
}
