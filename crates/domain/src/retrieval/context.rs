//! Secret redaction and deterministic judge state budget packing.

/// Minimum allowed judge state character budget.
pub const MIN_STATE_MAX_CHARS: usize = 1_000;
/// Clipping ellipsis marker inserted between head and tail slices.
const CLIP_MARKER: &str = " \u{2026} ";
/// Secret token prefixes redacted before outbound encoding.
const SECRET_PREFIXES: &[&str] = &["sk-", "ghp_", "gho_", "AKIA", "Bearer "];

/// Inputs used to assemble the outbound `/v1/systemone` `"state"` string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JudgeContextInput<'a> {
    /// Current user prompt or pull query.
    pub current_request: &'a str,
    /// Optional project role/instruction block.
    pub project_instructions: Option<&'a str>,
    /// Optional recent dialogue turns (oldest to newest).
    pub dialogue_turns: &'a [&'a str],
    /// Allowlisted domain tags from `TouchSet`.
    pub read_domain_tags: &'a [&'a str],
    /// Explicit endpoint opt-in for `READ DOMAINS` section.
    pub allow_read_signals: bool,
    /// Total state budget in Unicode scalar values.
    pub state_max_chars: usize,
}

fn is_secret_token(word: &str) -> bool {
    let trimmed = word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')'));
    if SECRET_PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.contains("api_key=") || lower.contains("password=") || lower.contains("secret=")
}

/// Redacts common credential token patterns from untrusted text prior to packing.
pub fn redact_secrets(text: &str) -> String {
    let mut lines = Vec::new();
    let mut in_private_key = false;
    for line in text.lines() {
        if line.contains("BEGIN") && line.contains("PRIVATE KEY") {
            in_private_key = true;
            lines.push("[REDACTED_KEY]".to_string());
            continue;
        }
        if in_private_key {
            if line.contains("END") && line.contains("PRIVATE KEY") {
                in_private_key = false;
            }
            continue;
        }
        let redacted_words: Vec<String> = line
            .split_whitespace()
            .map(|w| {
                if is_secret_token(w) {
                    "[REDACTED]".to_string()
                } else {
                    w.to_string()
                }
            })
            .collect();
        lines.push(redacted_words.join(" "));
    }
    lines.join("\n")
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

fn pack_dialogue(turns: &[&str], room: usize) -> Option<String> {
    let header = "RECENT DIALOGUE:\n";
    let header_len = header.chars().count();
    if turns.is_empty() || room <= header_len {
        return None;
    }
    let mut used = header_len;
    let mut picked: Vec<String> = Vec::new();
    for raw in turns.iter().rev() {
        let cleaned = clip_middle(&redact_secrets(raw), 600);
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

/// Deterministically redacts and packs the judge state within `max(state_max_chars, 1000)`.
///
/// The `READ DOMAINS:` section is packed last and emitted only when `allow_read_signals = true`.
pub fn pack_judge_state(input: &JudgeContextInput<'_>) -> String {
    let budget = input.state_max_chars.max(MIN_STATE_MAX_CHARS);
    let req_header = "CURRENT REQUEST:\n";
    let req_budget = (budget / 2).saturating_sub(req_header.chars().count());
    let req_body = redact_secrets(input.current_request.trim());
    let req_section = (!req_body.is_empty())
        .then(|| format!("{req_header}{}", clip_middle(&req_body, req_budget)));
    let req_len = req_section.as_deref().map_or(0, |s| s.chars().count());
    let unused_req = (budget / 2).saturating_sub(req_len);
    let role_header = "AGENT ROLE:\n";
    let role_budget =
        ((budget * 35) / 100 + unused_req).saturating_sub(role_header.chars().count());
    let role_section = input
        .project_instructions
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            format!(
                "{role_header}{}",
                clip_middle(&redact_secrets(s), role_budget)
            )
        });
    let fixed_len = req_len + role_section.as_deref().map_or(0, |s| s.chars().count() + 2);
    let dialogue_section = pack_dialogue(input.dialogue_turns, budget.saturating_sub(fixed_len));
    let mut sections: Vec<String> = Vec::new();
    if let Some(s) = role_section {
        sections.push(s);
    }
    if let Some(s) = dialogue_section {
        sections.push(s);
    }
    if let Some(s) = req_section {
        sections.push(s);
    }
    if input.allow_read_signals && !input.read_domain_tags.is_empty() {
        let used: usize = sections.iter().map(|s| s.chars().count()).sum::<usize>()
            + sections.len().saturating_mul(2);
        let remaining = budget.saturating_sub(used);
        let read_section = format!("READ DOMAINS: {}", input.read_domain_tags.join(", "));
        if read_section.chars().count() <= remaining {
            sections.push(read_section);
        }
    }
    sections.join("\n\n")
}
