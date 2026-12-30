//! Collision-free protected technical literal extraction and code-literal guards.

use std::collections::BTreeSet;

use super::{MAX_PROTECTED_LITERALS, ProtectedLiteral, ProtectedLiteralKind};

const LANGUAGE_TOKENS: &[&str] = &["c++", "c#", "f#", "g++", "clang++", "tla+"];

const TECH_IDENTIFIERS: &[&str] = &[
    "a11y",
    "bm25",
    "bm25f",
    "cargo",
    "cli",
    "clippy",
    "css",
    "csv",
    "dns",
    "docker",
    "docx",
    "e2e",
    "ec2",
    "elf",
    "fts5",
    "golang",
    "grpc",
    "html",
    "http",
    "https",
    "i18n",
    "java",
    "javascript",
    "json",
    "jwt",
    "k8s",
    "kafka",
    "l10n",
    "lean4",
    "mcp",
    "nestjs",
    "nextjs",
    "noul",
    "oauth2",
    "onnx",
    "opensearch",
    "p95",
    "pcap",
    "pdf",
    "playwright",
    "postgres",
    "postgresql",
    "python",
    "react",
    "redis",
    "redpanda",
    "rss",
    "rust",
    "rustfmt",
    "s3",
    "sql",
    "sqlite",
    "ssh",
    "storybook",
    "svg",
    "tcp",
    "tlc",
    "tls",
    "toml",
    "typescript",
    "udp",
    "utf8",
    "valkey",
    "vitest",
    "wal",
    "wasm",
    "xlsx",
    "yaml",
    "z3",
];

const CODE_LITERALS: &[&str] = &[
    "async", "await", "class", "const", "enum", "fn", "git", "impl", "join", "let", "match", "mod",
    "mut", "pragma", "pub", "ref", "select", "struct", "trait", "type", "use",
];

/// Encodes a lowercased protected literal into a collision-free pure ASCII alphanumeric FTS token.
///
/// Strict injectivity: `encode(a) == encode(b) <=> a == b`. SQLite `unicode61` never splits it.
#[must_use]
pub fn encode_protected_literal(lower: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(4 + lower.len() * 2);
    out.push_str("xlit");
    for byte in lower.as_bytes() {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

/// Returns true when `lower` is a reserved code literal that must never be destructively stemmed.
#[must_use]
pub fn is_protected_code_literal(lower: &str) -> bool {
    CODE_LITERALS.contains(&lower)
        || LANGUAGE_TOKENS.contains(&lower)
        || TECH_IDENTIFIERS.contains(&lower)
}

/// Returns true when `token` is a natural-language word eligible for Snowball stemming.
#[must_use]
pub fn is_natural_language_span(token: &str) -> bool {
    let lower = token.to_lowercase();
    if lower.chars().count() < 3 || is_protected_code_literal(&lower) {
        return false;
    }
    if lower.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let has_alpha = lower.chars().any(char::is_alphabetic);
    let only_letters = lower.chars().all(|c| c.is_alphabetic() || c == '\u{0301}');
    has_alpha && only_letters
}

const LEADING_PUNCT: &[char] = &['(', '[', '{', '"', '\'', '\u{00ab}', ',', ';', ':'];
const TRAILING_PUNCT: &[char] = &[
    ')', ']', '}', '"', '\'', '\u{00bb}', ',', ';', ':', '?', '!', '.',
];

fn strip_outer_punct(text: &str) -> &str {
    text.trim_start_matches(LEADING_PUNCT)
        .trim_end_matches(TRAILING_PUNCT)
}

fn trim_outer_punctuation(raw: &str) -> (&str, bool) {
    let outer = strip_outer_punct(raw);
    let in_code_ticks = outer.starts_with('`') && outer.ends_with('`') && outer.len() >= 3;
    let unquoted = outer.trim_matches('`');
    (strip_outer_punct(unquoted), in_code_ticks)
}

fn is_cli_flag(lower: &str) -> bool {
    let Some(rest) = lower.strip_prefix("--") else {
        return false;
    };
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    rest.len() >= 2
        && first.is_ascii_alphanumeric()
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn has_delimited_segments(
    lower: &str,
    sep: char,
    allow_empty_edges: bool,
    seg_ok: impl Fn(&str) -> bool,
) -> bool {
    if !allow_empty_edges && (lower.starts_with(sep) || lower.ends_with(sep)) {
        return false;
    }
    let mut count = 0usize;
    for seg in lower.split(sep) {
        if seg.is_empty() {
            if !allow_empty_edges {
                return false;
            }
            continue;
        }
        if !seg_ok(seg) {
            return false;
        }
        count += 1;
    }
    count >= 2
}

fn is_slashed_path(lower: &str) -> bool {
    !lower.contains("://")
        && lower.len() >= 3
        && has_delimited_segments(lower, '/', true, |seg| {
            seg.chars().any(|c| c.is_ascii_alphanumeric())
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        })
}

fn is_dotted_path(lower: &str) -> bool {
    !lower.contains('/')
        && lower.chars().any(|c| c.is_ascii_alphabetic())
        && has_delimited_segments(lower, '.', false, |seg| {
            seg.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

fn is_hyphen_slug(lower: &str) -> bool {
    has_delimited_segments(lower, '-', false, |seg| {
        seg.chars().any(char::is_alphanumeric)
            && seg.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

fn classify_literal(lower: &str, in_code_ticks: bool) -> Option<ProtectedLiteralKind> {
    if LANGUAGE_TOKENS.contains(&lower) {
        return Some(ProtectedLiteralKind::LanguageToken);
    }
    if is_cli_flag(lower) {
        return Some(ProtectedLiteralKind::CliFlag);
    }
    if is_slashed_path(lower) {
        return Some(ProtectedLiteralKind::SlashedPath);
    }
    if is_dotted_path(lower) {
        return Some(ProtectedLiteralKind::DottedPath);
    }
    if is_hyphen_slug(lower) {
        return Some(ProtectedLiteralKind::HyphenSlug);
    }
    if TECH_IDENTIFIERS.contains(&lower) {
        return Some(ProtectedLiteralKind::TechIdentifier);
    }
    if lower == "git" || (in_code_ticks && CODE_LITERALS.contains(&lower)) {
        return Some(ProtectedLiteralKind::CodeLiteral);
    }
    None
}

/// Extracts bounded, deduplicated protected technical literals from a raw user query
/// BEFORE appending weak touch tags or running morphological stemming.
#[must_use]
pub fn extract_protected_literals(raw: &str) -> Vec<ProtectedLiteral> {
    extract_protected_literals_bounded(raw, MAX_PROTECTED_LITERALS)
}

/// Extracts protected technical literals up to an explicit caller bound `max`.
#[must_use]
pub fn extract_protected_literals_bounded(raw: &str, max: usize) -> Vec<ProtectedLiteral> {
    if max == 0 {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for part in raw.split_whitespace() {
        let (cleaned, in_code_ticks) = trim_outer_punctuation(part);
        if cleaned.is_empty() {
            continue;
        }
        let lower = cleaned.to_lowercase();
        if let Some(kind) = classify_literal(&lower, in_code_ticks)
            && seen.insert(lower.clone())
        {
            out.push(ProtectedLiteral {
                encoded: encode_protected_literal(&lower),
                raw: lower,
                kind,
            });
            if out.len() >= max {
                break;
            }
        }
    }
    out
}
