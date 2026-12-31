//! Surgical frontmatter repair patch builder preserving keys, comments, EOLs, and body bytes.

use std::collections::BTreeSet;
use std::ops::Range;

#[cfg(test)]
mod tests;

use super::{
    FieldSpan, FrontmatterSpan, INVALID_YAML, KeywordEdit, ParseError, SkillFrontmatter,
    SkillIssueCode, SkillIssueSeverity, SkillValidationReport, ValueSpans, error_report,
    format_keywords_value, merge_keywords, push_diag, split_frontmatter,
    validate_parsed_frontmatter, yaml, yaml_quote,
};

enum BlockRow<'a> {
    CommentOrBlank(&'a str),
    Item {
        indent: &'a str,
        raw: &'a str,
        lower: String,
        has_comment: bool,
    },
}

fn parse_block_row(line: &str) -> Option<BlockRow<'_>> {
    let trimmed = line.trim_start_matches(' ');
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return Some(BlockRow::CommentOrBlank(line));
    }
    let rest = trimmed.strip_prefix('-')?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let indent = &line[..line.len() - trimmed.len()];
    let (parsed, trailing) = yaml::parse_inline_scalar(rest)?;
    let has_comment = trailing.trim_start().starts_with('#');
    Some(BlockRow::Item {
        indent,
        raw: line,
        lower: parsed.to_lowercase(),
        has_comment,
    })
}

fn block_has_comments(header: &str, rows: &[BlockRow<'_>]) -> bool {
    header.contains('#')
        || rows.iter().any(|row| match row {
            BlockRow::CommentOrBlank(line) => line.trim_start().starts_with('#'),
            BlockRow::Item { has_comment, .. } => *has_comment,
        })
}

fn first_item_indent<'a>(rows: &[BlockRow<'a>]) -> &'a str {
    rows.iter()
        .find_map(|row| match row {
            BlockRow::Item { indent, .. } => Some(*indent),
            BlockRow::CommentOrBlank(_) => None,
        })
        .unwrap_or("  ")
}

fn collect_retained_rows(
    rows: &[BlockRow<'_>],
    keep_all: bool,
    target_set: &BTreeSet<String>,
    lines: &mut Vec<String>,
    emitted: &mut BTreeSet<String>,
) -> Option<()> {
    for row in rows {
        match row {
            BlockRow::CommentOrBlank(line) => lines.push((*line).to_owned()),
            BlockRow::Item { raw, lower, .. }
                if (keep_all || target_set.contains(lower)) && emitted.insert(lower.clone()) =>
            {
                lines.push((*raw).to_owned());
            }
            // Removal and case-insensitive deduplication must both preserve annotations.
            BlockRow::Item {
                has_comment: true, ..
            } => return None,
            BlockRow::Item { .. } => {}
        }
    }
    Some(())
}

fn render_comment_preserving_block(
    header: &str,
    rows: &[BlockRow<'_>],
    edit: &KeywordEdit,
    target_keywords: &[String],
    nl: &str,
) -> Option<String> {
    let target_set: BTreeSet<String> = target_keywords.iter().map(|k| k.to_lowercase()).collect();
    let keep_all = matches!(edit, KeywordEdit::Add(_));
    if !keep_all && target_set.is_empty() && block_has_comments(header, rows) {
        return None;
    }
    let indent = first_item_indent(rows);
    let mut lines = vec![header.to_owned()];
    let mut emitted = BTreeSet::new();
    collect_retained_rows(rows, keep_all, &target_set, &mut lines, &mut emitted)?;
    for kw in target_keywords {
        if emitted.insert(kw.to_lowercase()) {
            lines.push(format!("{indent}- {}", yaml_quote(kw)));
        }
    }
    Some(lines.join(nl))
}

fn replace_keywords_whole_line(
    slice: &str,
    edit: &KeywordEdit,
    target_keywords: &[String],
    nl: &str,
) -> Option<String> {
    let mut split = slice.split(nl);
    let header = split.next()?;
    let rows: Vec<BlockRow<'_>> = split.map(parse_block_row).collect::<Option<_>>()?;
    if matches!(edit, KeywordEdit::Set(_)) && !block_has_comments(header, &rows) {
        return Some(format!(
            "keywords: {}",
            format_keywords_value(target_keywords)
        ));
    }
    render_comment_preserving_block(header, &rows, edit, target_keywords, nl)
}

fn apply_field_replacement(
    frontmatter: &mut String,
    replacements: &mut Vec<(Range<usize>, String)>,
    spans: &ValueSpans,
    key: &str,
    value: String,
    nl: &str,
) {
    match spans.get(key) {
        Some(FieldSpan::Inline(range)) => replacements.push((range.clone(), value)),
        Some(FieldSpan::WholeLine(range)) => {
            replacements.push((range.clone(), format!("{key}: {value}")));
        }
        None => frontmatter.push_str(&format!("{key}: {value}{nl}")),
    }
}

pub(super) fn surgical_repair(
    span: &FrontmatterSpan<'_>,
    fm: &SkillFrontmatter,
    dir_slug: &str,
    spans: &ValueSpans,
    keyword_plan: Option<(&KeywordEdit, &[String])>,
) -> Option<String> {
    let mut frontmatter = span.fm_text.to_string();
    let mut replacements = Vec::new();
    for (key, old, replacement) in [
        ("name", fm.name.as_deref(), yaml_quote(dir_slug)),
        ("description", fm.description.as_deref(), yaml_quote("")),
    ] {
        if old.is_none_or(|text| text.trim().is_empty()) {
            apply_field_replacement(
                &mut frontmatter,
                &mut replacements,
                spans,
                key,
                replacement,
                span.nl,
            );
        }
    }
    if let Some((edit, keywords)) = keyword_plan {
        match spans.get("keywords") {
            Some(FieldSpan::WholeLine(range)) => {
                let replacement = replace_keywords_whole_line(
                    &span.fm_text[range.clone()],
                    edit,
                    keywords,
                    span.nl,
                )?;
                replacements.push((range.clone(), replacement));
            }
            _ => apply_field_replacement(
                &mut frontmatter,
                &mut replacements,
                spans,
                "keywords",
                format_keywords_value(keywords),
                span.nl,
            ),
        }
    }
    replacements.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    for (range, value) in replacements {
        frontmatter.replace_range(range, &value);
    }
    Some(format!(
        "---{}{frontmatter}{}",
        span.nl, span.close_and_body
    ))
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

pub(super) fn offer_repair(report: &mut SkillValidationReport, repair: String) {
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

pub(super) fn missing_frontmatter(
    raw: &str,
    dir_slug: &str,
    keyword_edit: Option<&KeywordEdit>,
) -> SkillValidationReport {
    let body = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let nl = body
        .find('\n')
        .filter(|&i| body[..i].ends_with('\r'))
        .map_or("\n", |_| "\r\n");
    let kw_line = match keyword_edit {
        Some(edit) => match merge_keywords(&[], edit) {
            Ok(kws) => format!("keywords: {}{nl}", format_keywords_value(&kws)),
            Err(code) => {
                return error_report(dir_slug, code, "invalid operator keyword edit", false);
            }
        },
        None => String::new(),
    };
    let repair = format!(
        "---{nl}name: {}{nl}description: \"\"{nl}{kw_line}---{nl}{body}",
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
