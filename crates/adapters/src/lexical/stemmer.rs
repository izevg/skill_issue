//! Symmetric EN/RU Snowball morphology restricted strictly to natural-language spans.

use std::collections::BTreeSet;

use rust_stemmers::{Algorithm, Stemmer};
use skill_issue_domain::retrieval::{extract_protected_literals, is_natural_language_span};

const STOPWORDS_EN_RU: &[&str] = &[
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
    "\u{0438}\u{043b}\u{0438}",
    "\u{043f}\u{0440}\u{0438}",
    "\u{0431}\u{0435}\u{0437}",
    "\u{043d}\u{0430}\u{0434}\u{043e}",
    "\u{043d}\u{0443}\u{0436}\u{043d}\u{043e}",
];

/// Normalizes text for lexical matching: lowercase + Cyrillic `ё` -> `е` equivalence.
pub fn normalize_for_lexical(text: &str) -> String {
    text.to_lowercase().replace('\u{0451}', "\u{0435}")
}

fn is_cyrillic_char(ch: char) -> bool {
    matches!(ch, '\u{0400}'..='\u{04FF}')
}

fn is_ascii_latin_word(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|ch| ch.is_ascii_alphabetic())
}

fn is_cyrillic_word(word: &str) -> bool {
    !word.is_empty() && word.chars().all(is_cyrillic_char)
}

const OUTER_PUNCT: &[char] = &[
    '(', ')', '[', ']', '{', '}', '"', '\'', '\u{00ab}', '\u{00bb}', ',', ';', ':', '?', '!',
];

fn clean_natural_span(raw: &str) -> Option<String> {
    let outer = raw
        .trim_start_matches(OUTER_PUNCT)
        .trim_end_matches(OUTER_PUNCT)
        .trim_end_matches('.');
    if outer.is_empty()
        || outer.starts_with('`')
        || outer.ends_with('`')
        || outer.starts_with('-')
        || outer.contains(['/', '.', '-', '_', '+', '#'])
        || !extract_protected_literals(raw).is_empty()
    {
        return None;
    }
    let normalized = normalize_for_lexical(outer);
    let usable =
        !STOPWORDS_EN_RU.contains(&normalized.as_str()) && is_natural_language_span(&normalized);
    usable.then_some(normalized)
}

fn stem_with_pair(en: &Stemmer, ru: &Stemmer, normalized: &str) -> Option<String> {
    if is_cyrillic_word(normalized) {
        let stemmed = ru.stem(normalized);
        return (stemmed.chars().count() >= 2).then(|| format!("xstmru{stemmed}"));
    }
    if is_ascii_latin_word(normalized) {
        let stemmed = en.stem(normalized);
        return (stemmed.chars().count() >= 2).then(|| format!("xstmen{stemmed}"));
    }
    None
}

/// Stems one candidate surface token symmetrically when it is a natural-language EN/RU word.
pub fn stem_single_token(token: &str) -> Option<String> {
    let normalized = clean_natural_span(token)?;
    let en = Stemmer::create(Algorithm::English);
    let ru = Stemmer::create(Algorithm::Russian);
    stem_with_pair(&en, &ru, &normalized)
}

/// Extracts bounded, deduplicated symmetric EN/RU Snowball stem tokens from natural-language spans.
///
/// Protected literals, code literals, paths, flags, digits, and stopwords are skipped untouched.
pub fn stem_natural_tokens(text: &str, max_stems: usize) -> Vec<String> {
    if max_stems == 0 {
        return Vec::new();
    }
    let en = Stemmer::create(Algorithm::English);
    let ru = Stemmer::create(Algorithm::Russian);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in text.split_whitespace() {
        let Some(normalized) = clean_natural_span(raw) else {
            continue;
        };
        if let Some(encoded) = stem_with_pair(&en, &ru, &normalized)
            && seen.insert(encoded.clone())
        {
            out.push(encoded);
            if out.len() >= max_stems {
                break;
            }
        }
    }
    out
}
