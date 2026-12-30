//! Unicode tokenizer, RU/EN synonym enrichment, FTS query builder, and topic drift.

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
    ("\u{0440}\u{0430}\u{0441}\u{0442}", "rust"),
];

// Only the legacy baseline expands this pair without a contextual cue.
const AMBIGUOUS_TABLE: (&str, &str) = (
    "\u{0442}\u{0430}\u{0431}\u{043b}\u{0438}\u{0446}\u{0430}",
    "xlsx",
);

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

fn is_token_char(ch: char) -> bool {
    ch.is_alphanumeric() || is_combining_mark(ch)
}

fn base_char_count(text: &str) -> usize {
    text.chars().filter(|ch| !is_combining_mark(*ch)).count()
}

fn is_valid_hyphenated_slug(cleaned: &str) -> bool {
    cleaned.contains('-')
        && cleaned.split('-').all(|segment| {
            segment.chars().any(char::is_alphanumeric)
                && segment.chars().all(|ch| is_token_char(ch) || ch == '_')
        })
}

fn push_if_valid_part(part: &str, out: &mut Vec<String>) {
    if base_char_count(part) >= 2 && !STOPWORDS.contains(&part.to_lowercase().as_str()) {
        out.push(part.to_string());
    }
}

fn push_alnum_parts(slug: &str, out: &mut Vec<String>) {
    let mut start: Option<usize> = None;
    for (idx, ch) in slug.char_indices() {
        if is_token_char(ch) {
            start.get_or_insert(idx);
        } else if let Some(s) = start.take() {
            push_if_valid_part(&slug[s..idx], out);
        }
    }
    if let Some(s) = start {
        push_if_valid_part(&slug[s..], out);
    }
}

/// Splits text into lowercased Unicode tokens while preserving valid hyphenated slugs.
///
/// Punctuation-only tokens like `"---"` and malformed slugs like `"-a-"` or `"a--b"`
/// are never emitted as hyphenated slugs.
pub fn tokenize_query(text: &str) -> Vec<String> {
    split_query(&text.to_lowercase())
}

/// Isolated surface tokenizer exclusively for `7,000-bps` topic-drift detection.
///
/// Strictly independent of Phase 2 morphological stemming, protected literal encoding,
/// and Aho-Corasick concept triggers so retrieval arm toggles never alter topic-reset behavior.
pub fn tokenize_topic_drift(text: &str) -> Vec<String> {
    tokenize_query(text)
}

/// Returns true when `query` yields at least one usable FTS5 term or protected technical literal.
pub fn has_usable_query_terms(query: &str) -> bool {
    !build_fts_terms(query).is_empty()
        || !super::lexical::extract_protected_literals(query).is_empty()
}

// Keep the caller's spelling until SQLite has applied its own Unicode version.
fn split_query(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for raw in text.split_whitespace() {
        let cleaned = raw.trim_matches(|c: char| !is_token_char(c) && c != '-' && c != '_');
        if cleaned.is_empty() {
            continue;
        }
        if is_valid_hyphenated_slug(cleaned) {
            tokens.push(cleaned.to_string());
        }
        push_alnum_parts(cleaned, &mut tokens);
    }
    tokens
}

/// Expands tokens with bidirectional RU/EN synonyms preserving deterministic uniqueness.
pub fn enrich_tokens_ru_en(tokens: &[String]) -> Vec<String> {
    expand_synonyms(tokens, Some(AMBIGUOUS_TABLE))
}

fn expand_synonyms(tokens: &[String], extra: Option<(&str, &str)>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for tok in tokens {
        if seen.insert(tok.clone()) {
            out.push(tok.clone());
        }
        let lookup = tok.to_lowercase();
        for (ru, en) in SYNONYMS.iter().copied().chain(extra) {
            if lookup == ru && seen.insert(en.to_string()) {
                out.push(en.to_string());
            } else if lookup == en && seen.insert(ru.to_string()) {
                out.push(ru.to_string());
            }
        }
    }
    out
}

fn terms_from_tokens(tokens: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for tok in tokens {
        let exact = if tok.contains('-') {
            format!("\"{tok}\"")
        } else {
            tok.clone()
        };
        if seen.insert(exact.clone()) {
            out.push(exact);
        }
        if !tok.contains('-') && base_char_count(&tok) >= 4 {
            let prefix = format!("{tok}*");
            if seen.insert(prefix.clone()) {
                out.push(prefix);
            }
        }
    }
    out
}

/// Keeps exact and prefix translations in BM25 while leaving ambiguous pairs to context rules.
pub fn build_unambiguous_fts_terms(text: &str) -> Vec<String> {
    terms_from_tokens(expand_synonyms(&split_query(text), None))
}

/// Constructs original-spelling Stage 1 FTS5 query terms: exact terms (quoted if hyphenated)
/// plus `<token>*` prefix variants for plain alphanumeric tokens of length `>= 4`.
pub fn build_fts_terms(text: &str) -> Vec<String> {
    terms_from_tokens(enrich_tokens_ru_en(&split_query(text)))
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
