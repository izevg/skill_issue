//! Pre-assembly secret redaction, typed approved context, and exact budget packing.

use crate::governor::touch_set::domain_tags_for_mask;

/// Minimum allowed judge state character budget.
pub const MIN_STATE_MAX_CHARS: usize = 1_000;
/// Clipping ellipsis marker inserted between head and tail slices.
const CLIP_MARKER: &str = " \u{2026} ";
/// Secret token prefixes redacted before tokenization or assembly.
const SECRET_PREFIXES: &[&str] = &["sk-", "ghp_", "gho_", "AKIA", "eyJ"];
/// Secret key=value assignment markers redacted before tokenization or assembly.
const SECRET_ASSIGNMENTS: &[&str] = &["api_key=", "password=", "secret=", "token="];

/// Explicitly approved outbound context fields governed by endpoint privacy policy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovedContext<'a> {
    /// Approved redacted current request (omitted if denied by policy).
    pub current_request: Option<&'a str>,
    /// Approved redacted project instructions (omitted if denied by policy).
    pub project_instructions: Option<&'a str>,
    /// Approved dialogue turns oldest to newest (empty if denied by policy).
    pub dialogue_turns: &'a [&'a str],
    /// Verified strong domain bitmask from `TouchSet` (never raw paths or strings).
    pub read_domain_mask: u64,
    /// Explicit endpoint opt-in for `READ DOMAINS` section.
    pub allow_read_signals: bool,
    /// Extra operator-configured literal secret substrings to redact.
    pub extra_secrets: &'a [&'a str],
}

/// Inputs used to assemble the outbound `/v1/systemone` `"state"` string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JudgeContextInput<'a> {
    /// Policy-approved context fields.
    pub approved: ApprovedContext<'a>,
    /// Total state budget in Unicode scalar values.
    pub state_max_chars: usize,
}

/// Local privacy or state validation failure before scorer use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgeStateError {
    /// A denied token or ambiguous credential remained after assembly.
    ResidualDeniedMaterial,
    /// No approved text or verified read signal was available.
    EmptyState,
    /// The assembled state exceeds the configured character budget.
    BudgetExceeded,
}

fn strip_pem_blocks(text: &str) -> String {
    let mut lines = Vec::new();
    let mut in_key = false;
    for line in text.lines() {
        if line.contains("BEGIN") && line.contains("PRIVATE KEY") {
            in_key = true;
            lines.push("[REDACTED_KEY]".to_string());
        } else if in_key {
            if line.contains("END") && line.contains("PRIVATE KEY") {
                in_key = false;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    lines.join("\n")
}

fn bearer_token_ranges(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let ascii = text.to_ascii_lowercase();
    ascii
        .match_indices("bearer")
        .filter_map(|(start, scheme)| {
            let boundary = text[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_');
            let after_scheme = start + scheme.len();
            let rest = &text[after_scheme..];
            let token = rest.trim_start_matches([' ', '\t']);
            if !boundary || rest.len() == token.len() {
                return None;
            }
            let token = token.trim_start_matches(['"', '\'']);
            let start = text.len() - token.len();
            let end = token
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')'))
                .unwrap_or(token.len());
            (end > 0).then_some(start..start + end)
        })
        .collect::<Vec<_>>()
        .into_iter()
}

fn redact_bearer_pairs(text: &str) -> String {
    let mut out = text.to_string();
    let ranges: Vec<_> = bearer_token_ranges(text).collect();
    for range in ranges.into_iter().rev() {
        out.replace_range(range, "[REDACTED]");
    }
    out
}

fn is_secret_token(word: &str) -> bool {
    let trimmed = word.trim_matches(['"', '\'', ',', ';', '(', ')', '[', ']', '{', '}']);
    if SECRET_PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    SECRET_ASSIGNMENTS.iter().any(|k| lower.contains(k))
}

fn redact_tokens(text: &str) -> String {
    let mut lines = Vec::new();
    for line in text.lines() {
        let words: Vec<String> = line
            .split_whitespace()
            .map(|w| {
                if is_secret_token(w) {
                    "[REDACTED]".to_string()
                } else {
                    w.to_string()
                }
            })
            .collect();
        lines.push(words.join(" "));
    }
    lines.join("\n")
}

/// Redacts PEM blocks, configured literal secrets, `Bearer <tok>`, JWTs, and token patterns
/// before any tokenization, clipping, or formatting.
pub fn redact_secrets(text: &str, extra_secrets: &[&str]) -> String {
    let mut stage = strip_pem_blocks(text);
    for secret in extra_secrets {
        if !secret.is_empty() {
            stage = stage.replace(secret, "[REDACTED]");
        }
    }
    let bearer_clean = redact_bearer_pairs(&stage);
    redact_tokens(&bearer_clean)
}

fn clip_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    let marker_len = CLIP_MARKER.chars().count();
    if max_chars <= marker_len {
        return chars.into_iter().take(max_chars).collect();
    }
    let room = max_chars - marker_len;
    let head = room.div_ceil(2);
    let tail = room - head;
    let mut out: String = chars[..head].iter().collect();
    out.push_str(CLIP_MARKER);
    let tail_slice: String = chars[chars.len() - tail..].iter().collect();
    out.push_str(&tail_slice);
    out
}

fn pack_dialogue(turns: &[&str], extra_secrets: &[&str], room: usize) -> Option<String> {
    let header = "RECENT DIALOGUE:\n";
    let header_len = header.chars().count();
    if turns.is_empty() || room <= header_len {
        return None;
    }
    let mut used = header_len;
    let mut picked: Vec<String> = Vec::new();
    for raw in turns.iter().rev() {
        let cleaned = clip_middle(&redact_secrets(raw, extra_secrets), 600);
        if cleaned.is_empty() {
            continue;
        }
        let add = cleaned.chars().count() + usize::from(!picked.is_empty());
        if used + add > room {
            break;
        }
        used += add;
        picked.push(cleaned);
    }
    if picked.is_empty() {
        return None;
    }
    picked.reverse();
    Some(format!("{header}{}", picked.join("\n")))
}

fn section_with_budget(
    header: &str,
    body: Option<&str>,
    extra: &[&str],
    cap: usize,
) -> Option<String> {
    let text = body.map(str::trim).filter(|s| !s.is_empty())?;
    let cleaned = redact_secrets(text, extra);
    if cleaned.is_empty() {
        return None;
    }
    let body_cap = cap.saturating_sub(header.chars().count());
    Some(format!("{header}{}", clip_middle(&cleaned, body_cap)))
}

fn used_with_separators(sections: &[Option<&String>]) -> usize {
    let present: Vec<&String> = sections.iter().filter_map(|s| *s).collect();
    let body_len: usize = present.iter().map(|s| s.chars().count()).sum();
    let gaps = present.len().saturating_sub(1);
    body_len + gaps * 2
}

fn contains_denied_material(text: &str, extra: &[&str]) -> bool {
    text.contains("PRIVATE KEY")
        || text.split_whitespace().any(is_secret_token)
        || extra
            .iter()
            .any(|secret| !secret.is_empty() && text.contains(secret))
        || bearer_token_ranges(text).any(|range| &text[range] != "[REDACTED]")
}

fn finish_state(
    sections: Vec<String>,
    extra: &[&str],
    budget: usize,
) -> Result<String, JudgeStateError> {
    let rendered = sections.join("\n\n");
    if rendered.is_empty() {
        return Err(JudgeStateError::EmptyState);
    }
    if sections
        .iter()
        .any(|section| contains_denied_material(section, extra))
        || contains_denied_material(&rendered, extra)
    {
        return Err(JudgeStateError::ResidualDeniedMaterial);
    }
    if rendered.chars().count() > budget {
        return Err(JudgeStateError::BudgetExceeded);
    }
    Ok(rendered)
}

/// Deterministically redacts and packs the judge state strictly within `max(state_max_chars, 1000)`.
///
/// Accounts for exact inter-section `"\n\n"` separator lengths before packing dialogue,
/// and derives `READ DOMAINS` strictly from the static 64-bit domain bitmask table.
pub fn pack_judge_state(input: &JudgeContextInput<'_>) -> Result<String, JudgeStateError> {
    pack_judge_state_with_signals(input).map(|(rendered, _)| rendered)
}

/// Packs the judge state and returns `(rendered_state, used_read_domain_mask)` where
/// `used_read_domain_mask` contains ONLY the strong bits actually emitted in `READ DOMAINS`.
pub fn pack_judge_state_with_signals(
    input: &JudgeContextInput<'_>,
) -> Result<(String, u64), JudgeStateError> {
    let budget = input.state_max_chars.max(MIN_STATE_MAX_CHARS);
    let extra = input.approved.extra_secrets;
    let req = section_with_budget(
        "CURRENT REQUEST:\n",
        input.approved.current_request,
        extra,
        budget / 2,
    );
    let req_len = req.as_deref().map_or(0, |s| s.chars().count());
    let unused_req = (budget / 2).saturating_sub(req_len);
    let role_cap = (budget / 100) * 35 + (budget % 100) * 35 / 100 + unused_req;
    let role = section_with_budget(
        "AGENT ROLE:\n",
        input.approved.project_instructions,
        extra,
        role_cap,
    );
    let known_mask = input.approved.read_domain_mask & known_domain_bits_mask();
    let read_section = (input.approved.allow_read_signals && known_mask != 0)
        .then(|| {
            let tags = domain_tags_for_mask(known_mask);
            (!tags.is_empty()).then(|| format!("READ DOMAINS: {}", tags.join(", ")))
        })
        .flatten();
    let fixed_count = usize::from(req.is_some()) + usize::from(role.is_some());
    let dialogue_gap = usize::from(fixed_count > 0) * 2;
    let fixed_len = used_with_separators(&[role.as_ref(), req.as_ref()]);
    let dialogue_room = budget.saturating_sub(fixed_len + dialogue_gap);
    let dialogue = pack_dialogue(input.approved.dialogue_turns, extra, dialogue_room);
    let mut sections: Vec<String> = Vec::new();
    for opt in [role, dialogue, req].into_iter().flatten() {
        sections.push(opt);
    }
    let mut used_read_mask = 0_u64;
    if let Some(read) = read_section {
        let cur_len = sections.join("\n\n").chars().count();
        let sep = usize::from(!sections.is_empty()) * 2;
        if cur_len + sep + read.chars().count() <= budget {
            sections.push(read);
            used_read_mask = known_mask;
        }
    }
    let rendered = finish_state(sections, extra, budget)?;
    Ok((rendered, used_read_mask))
}

fn known_domain_bits_mask() -> u64 {
    crate::governor::touch_set::DOMAIN_BITS
        .iter()
        .fold(0_u64, |acc, (idx, _)| acc | (1_u64 << idx))
}
