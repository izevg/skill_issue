//! Bounded `SKILL.md` frontmatter parser, validator, and reversible repair patch proposal.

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
    /// Missing `---` delimiters or malformed frontmatter.
    InvalidFrontmatter,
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
    /// Mixed LF/CRLF line endings inside frontmatter.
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

/// Validation result including an optional reversible normalized frontmatter repair patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillValidationReport {
    /// Parsed frontmatter when valid delimiters were present.
    pub frontmatter: Option<SkillFrontmatter>,
    /// Resolved stable skill identifier.
    pub resolved_id: String,
    /// Emitted diagnostics in detection order.
    pub diagnostics: Vec<SkillDiagnostic>,
    /// Optional proposed normalized replacement content (never auto-applied).
    pub proposed_repair: Option<String>,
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

fn unquote(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    trimmed.to_string()
}

fn parse_inline_list(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Vec::new();
    }
    trimmed[1..trimmed.len() - 1]
        .split(',')
        .map(unquote)
        .filter(|s| !s.is_empty())
        .collect()
}

fn strip_leading_nl(text: &str) -> &str {
    text.strip_prefix("\r\n")
        .or_else(|| text.strip_prefix('\n'))
        .unwrap_or(text)
}

fn split_frontmatter(raw: &str) -> Option<(&str, &str, &str)> {
    let (after_open, nl) = raw
        .strip_prefix("---\r\n")
        .map(|rest| (rest, "\r\n"))
        .or_else(|| raw.strip_prefix("---\n").map(|rest| (rest, "\n")))?;
    if let Some(pos) = after_open.find("\n---") {
        let body = strip_leading_nl(&after_open[pos + 4..]);
        return Some((&after_open[..pos], body, nl));
    }
    after_open
        .strip_prefix("---")
        .map(|body| ("", strip_leading_nl(body), nl))
}

fn apply_kv(fm: &mut SkillFrontmatter, key: &str, val: &str) {
    match key {
        "id" => fm.id = (!val.is_empty()).then(|| unquote(val)),
        "name" => fm.name = (!val.is_empty()).then(|| unquote(val)),
        "description" => fm.description = (!val.is_empty()).then(|| unquote(val)),
        "version" => fm.version = (!val.is_empty()).then(|| unquote(val)),
        "keywords" => fm.keywords = parse_inline_list(val),
        "tags" => fm.tags = parse_inline_list(val),
        "requires" => fm.requires = parse_inline_list(val),
        "conflicts_with" => fm.conflicts_with = parse_inline_list(val),
        _ => {}
    }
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

fn parse_fm_fields(fm_text: &str) -> Result<SkillFrontmatter, &'static str> {
    let mut fm = SkillFrontmatter::default();
    let mut active_list: Option<&str> = None;
    for line in fm_text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(item) = line.strip_prefix("- ") {
            let clean = unquote(item);
            if !clean.is_empty() {
                push_list_item(&mut fm, active_list, clean);
            }
            continue;
        }
        let (k, v) = line
            .split_once(':')
            .ok_or("frontmatter line missing colon separator")?;
        let (key, val) = (k.trim(), v.trim());
        if val.is_empty() && matches!(key, "keywords" | "tags" | "requires" | "conflicts_with") {
            active_list = Some(key);
        } else {
            active_list = None;
            apply_kv(&mut fm, key, val);
        }
    }
    Ok(fm)
}

fn render_repair(fm: &SkillFrontmatter, dir_slug: &str, body: &str, nl: &str) -> String {
    let name = fm.name.as_deref().unwrap_or(dir_slug);
    let desc = fm.description.as_deref().unwrap_or("");
    format!("---{nl}name: {name}{nl}description: \"{desc}\"{nl}---{nl}{body}")
}

fn validate_fields(
    fm: &SkillFrontmatter,
    resolved_id: &str,
    raw_len: usize,
    diagnostics: &mut Vec<SkillDiagnostic>,
) -> (bool, bool) {
    if !is_valid_skill_id(resolved_id) {
        push_diag(
            diagnostics,
            SkillIssueCode::InvalidSkillId,
            SkillIssueSeverity::Error,
            "skill_id violates [a-z0-9][a-z0-9._-]{0,127}",
        );
    }
    let mut needs_repair = false;
    if fm.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
        needs_repair = true;
        push_diag(
            diagnostics,
            SkillIssueCode::MissingName,
            SkillIssueSeverity::Warning,
            "missing name field; falling back to directory slug",
        );
    }
    let desc = fm.description.as_deref().unwrap_or("").trim();
    if desc.is_empty() {
        needs_repair = true;
        push_diag(
            diagnostics,
            SkillIssueCode::MissingDescription,
            SkillIssueSeverity::Warning,
            "description is empty; excluded from semantic judging",
        );
    } else if desc.chars().count() > MAX_DESCRIPTION_CHARS {
        push_diag(
            diagnostics,
            SkillIssueCode::DescriptionTooLong,
            SkillIssueSeverity::Warning,
            "description exceeds 600 characters",
        );
    }
    if fm.keywords.is_empty() {
        push_diag(
            diagnostics,
            SkillIssueCode::MissingKeywords,
            SkillIssueSeverity::Warning,
            "missing keywords weakens cross-lingual recall",
        );
    }
    if raw_len > MAX_INDEXED_BODY_BYTES {
        push_diag(
            diagnostics,
            SkillIssueCode::OversizedBody,
            SkillIssueSeverity::Warning,
            "SKILL.md exceeds 256 KiB indexing prefix",
        );
    }
    (needs_repair, !desc.is_empty())
}

fn invalid_report(
    dir_slug: &str,
    msg: &str,
    proposed_repair: Option<String>,
) -> SkillValidationReport {
    SkillValidationReport {
        frontmatter: None,
        resolved_id: dir_slug.to_string(),
        diagnostics: vec![SkillDiagnostic {
            code: SkillIssueCode::InvalidFrontmatter,
            severity: SkillIssueSeverity::Error,
            message: msg.to_string(),
        }],
        proposed_repair,
        recommendable: false,
    }
}

/// Parses and validates `SKILL.md` contents without mutating any files.
pub fn parse_and_validate_skill_md(raw: &str, dir_slug: &str) -> SkillValidationReport {
    let Some((fm_text, body, nl)) = split_frontmatter(raw) else {
        let repair = format!("---\nname: {dir_slug}\ndescription: \"\"\n---\n{raw}");
        return invalid_report(
            dir_slug,
            "missing or unterminated YAML frontmatter delimiters",
            Some(repair),
        );
    };
    let mut diagnostics = Vec::new();
    if fm_text.contains("\r\n") && fm_text.replace("\r\n", "").contains('\n') {
        push_diag(
            &mut diagnostics,
            SkillIssueCode::MixedLineEndings,
            SkillIssueSeverity::Error,
            "frontmatter mixes LF and CRLF line endings",
        );
    }
    let fm = match parse_fm_fields(fm_text) {
        Ok(parsed) => parsed,
        Err(msg) => return invalid_report(dir_slug, msg, None),
    };
    let resolved_id = fm.id.as_deref().unwrap_or(dir_slug).to_string();
    let (needs_repair, desc_present) =
        validate_fields(&fm, &resolved_id, raw.len(), &mut diagnostics);
    let has_error = diagnostics
        .iter()
        .any(|d| d.severity == SkillIssueSeverity::Error);
    let proposed_repair = needs_repair.then(|| render_repair(&fm, dir_slug, body, nl));
    SkillValidationReport {
        frontmatter: Some(fm),
        resolved_id,
        diagnostics,
        proposed_repair,
        recommendable: !has_error && desc_present,
    }
}
