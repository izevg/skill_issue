//! Unicode tokenizer, RU/EN synonym enrichment, and deterministic topic drift.

use std::collections::BTreeSet;

/// Minimal EN/RU stopword table (Russian encoded via Unicode escapes).
const STOPWORDS: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "that",
    "this",
    "from",
    "into",
    "are",
    "was",
    "not",
    "you",
    "can",
    "how",
    "\u{0438}",
    "\u{043d}\u{0430}",
    "\u{043f}\u{043e}",
    "\u{043d}\u{0435}",
    "\u{043a}\u{0430}\u{043a}",
    "\u{0447}\u{0442}\u{043e}",
    "\u{044d}\u{0442}\u{043e}",
    "\u{0434}\u{043b}\u{044f}",
    "\u{0438}\u{0437}",
];

/// Versioned RU/EN cross-lingual synonym pairs (Russian encoded via Unicode escapes).
const SYNONYMS: &[(&str, &str)] = &[
    ("\u{0442}\u{0435}\u{0441}\u{0442}", "test"),
    ("\u{0442}\u{0435}\u{0441}\u{0442}\u{044b}", "test"),
    ("\u{0431}\u{0430}\u{0437}\u{0430}", "database"),
    (
        "\u{043c}\u{0438}\u{0433}\u{0440}\u{0430}\u{0446}\u{0438}\u{044f}",
        "migration",
    ),
    ("\u{0434}\u{043e}\u{043a}\u{0435}\u{0440}", "docker"),
    (
        "\u{043a}\u{043e}\u{043d}\u{0442}\u{0435}\u{0439}\u{043d}\u{0435}\u{0440}",
        "container",
    ),
    ("\u{043e}\u{0448}\u{0438}\u{0431}\u{043a}\u{0430}", "error"),
    (
        "\u{0434}\u{043e}\u{043a}\u{0443}\u{043c}\u{0435}\u{043d}\u{0442}",
        "docx",
    ),
    (
        "\u{0442}\u{0430}\u{0431}\u{043b}\u{0438}\u{0446}\u{0430}",
        "xlsx",
    ),
    ("\u{0440}\u{0430}\u{0441}\u{0442}", "rust"),
];

fn push_alnum_parts(slug: &str, out: &mut Vec<String>) {
    let mut start: Option<usize> = None;
    for (idx, ch) in slug.char_indices() {
        if ch.is_alphanumeric() {
            start.get_or_insert(idx);
        } else if let Some(s) = start.take() {
            let part = &slug[s..idx];
            if part.chars().count() >= 2 && !STOPWORDS.contains(&part) {
                out.push(part.to_string());
            }
        }
    }
    if let Some(s) = start {
        let part = &slug[s..];
        if part.chars().count() >= 2 && !STOPWORDS.contains(&part) {
            out.push(part.to_string());
        }
    }
}

/// Splits text into lowercased Unicode tokens while preserving hyphenated slugs.
pub fn tokenize_query(text: &str) -> Vec<String> {
    let lowered = text.to_lowercase();
    let mut tokens = Vec::new();
    for raw in lowered.split_whitespace() {
        let cleaned = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.contains('-') && cleaned.chars().count() >= 3 {
            tokens.push(cleaned.to_string());
        }
        push_alnum_parts(cleaned, &mut tokens);
    }
    tokens
}

/// Expands tokens with bidirectional RU/EN synonyms preserving deterministic uniqueness.
pub fn enrich_tokens_ru_en(tokens: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for tok in tokens {
        if seen.insert(tok.clone()) {
            out.push(tok.clone());
        }
        for (ru, en) in SYNONYMS {
            if tok == *ru && seen.insert((*en).to_string()) {
                out.push((*en).to_string());
            } else if tok == *en && seen.insert((*ru).to_string()) {
                out.push((*ru).to_string());
            }
        }
    }
    out
}

/// Computes integer Jaccard drift in basis points `[0..=10_000]`.
///
/// Absent previous signature or exactly one empty set yields `10_000`.
/// Two observed empty sets yield `0`.
pub fn topic_drift_bps(current: &BTreeSet<String>, previous: Option<&BTreeSet<String>>) -> u16 {
    let Some(prev) = previous else {
        return 10_000;
    };
    if current.is_empty() && prev.is_empty() {
        return 0;
    }
    if current.is_empty() || prev.is_empty() {
        return 10_000;
    }
    let union_len = current.union(prev).count();
    let inter_len = current.intersection(prev).count();
    let diff = union_len.saturating_sub(inter_len);
    let num = 2_usize
        .saturating_mul(10_000)
        .saturating_mul(diff)
        .saturating_add(union_len);
    let bps = num / (2 * union_len);
    u16::try_from(bps.min(10_000)).unwrap_or(10_000)
}
