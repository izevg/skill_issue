//! Pure non-recursive `ReadGuard` classifier and native promotion rule (`THM-RG-01`..`02`).

/// Maximum input byte length permitted by the non-recursive scanner.
pub const MAX_SCAN_BYTES: usize = 16_384;
/// Maximum shell token count permitted by the non-recursive scanner.
pub const MAX_TOKENS: usize = 128;

/// Model-visible display completeness reported by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Visibility could not be attested.
    Unknown,
    /// Host truncated model-visible output.
    Truncated,
    /// Host transformed or summarized output.
    Transformed,
    /// Complete untransformed bytes inserted into model context.
    Complete,
}

/// Classification of a read operation's syntax before receipt promotion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadClass<P> {
    /// Candidate full literal read eligible for receipt-verified promotion.
    FullReadCandidate(P),
    /// Partial, windowed, filtered, piped, redirected, or rendered read.
    PartialOrFilteredRead(P),
    /// Malformed, ambiguous, dynamic, failed, or scan-bounded-out read.
    UnverifiableRead,
}

/// Normalized facts extracted from a native `read_file` tool invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFileFacts<'a> {
    /// Literal target path argument.
    pub path: &'a str,
    /// Verified tool exit status (`None` if unknown).
    pub success: Option<bool>,
    /// Reported model-visible completeness.
    pub visible: Visibility,
    /// True if any line/byte range, offset, or limit argument was provided.
    pub has_range: bool,
    /// True if any filter or transformation option was provided.
    pub has_filter: bool,
}

/// Classifies a structured native `read_file` call without inspecting file contents.
pub fn classify_read_file<'a>(facts: ReadFileFacts<'a>) -> ReadClass<&'a str> {
    if facts.success != Some(true) || facts.path.is_empty() || facts.path.len() > MAX_SCAN_BYTES {
        return ReadClass::UnverifiableRead;
    }
    if facts.has_range
        || facts.has_filter
        || matches!(
            facts.visible,
            Visibility::Truncated | Visibility::Transformed
        )
    {
        return ReadClass::PartialOrFilteredRead(facts.path);
    }
    if facts.visible != Visibility::Complete {
        return ReadClass::UnverifiableRead;
    }
    ReadClass::FullReadCandidate(facts.path)
}

const FILTER_COMMANDS: &[&str] = &[
    "head", "tail", "sed", "less", "more", "bat", "nl", "awk", "grep", "rg", "cut", "jq",
];

const SHELL_OPERATORS: &[char] = &['|', ';', '&', '>', '<', '`', '\n'];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token<'a> {
    raw: &'a str,
    quoted: bool,
}

fn scan_quoted<'a>(
    bytes: &[u8],
    src: &'a str,
    start: usize,
    quote: u8,
) -> Option<(&'a str, usize)> {
    let mut idx = start + 1;
    let mut escaped = false;
    while idx < bytes.len() {
        let b = bytes[idx];
        if quote == b'"' && b == b'\\' && !escaped {
            escaped = true;
            idx += 1;
            continue;
        }
        if b == quote && !escaped {
            return Some((&src[start + 1..idx], idx + 1));
        }
        escaped = false;
        idx += 1;
    }
    None
}

fn is_token_boundary(b: u8) -> bool {
    b.is_ascii_whitespace() || SHELL_OPERATORS.contains(&(b as char))
}

fn scan_next_token<'a>(cmd: &'a str, bytes: &[u8], idx: usize) -> Result<(Token<'a>, usize), ()> {
    let b = bytes[idx];
    if SHELL_OPERATORS.contains(&(b as char)) {
        return Ok((
            Token {
                raw: &cmd[idx..idx + 1],
                quoted: false,
            },
            idx + 1,
        ));
    }
    if b == b'\'' || b == b'"' {
        let (inner, next) = scan_quoted(bytes, cmd, idx, b).ok_or(())?;
        return Ok((
            Token {
                raw: inner,
                quoted: true,
            },
            next,
        ));
    }
    let mut end = idx;
    while end < bytes.len() && !is_token_boundary(bytes[end]) {
        if bytes[end] == b'\'' || bytes[end] == b'"' {
            return Err(());
        }
        end += 1;
    }
    Ok((
        Token {
            raw: &cmd[idx..end],
            quoted: false,
        },
        end,
    ))
}

fn tokenize_shell(cmd: &str) -> Result<Vec<Token<'_>>, ()> {
    if cmd.len() > MAX_SCAN_BYTES {
        return Err(());
    }
    let bytes = cmd.as_bytes();
    let mut tokens = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx].is_ascii_whitespace() {
            idx += 1;
            continue;
        }
        if tokens.len() >= MAX_TOKENS {
            return Err(());
        }
        let (tok, next) = scan_next_token(cmd, bytes, idx)?;
        tokens.push(tok);
        idx = next;
    }
    Ok(tokens)
}

fn has_unquoted_operator(tokens: &[Token<'_>]) -> bool {
    tokens
        .iter()
        .any(|t| !t.quoted && SHELL_OPERATORS.contains(&t.raw.chars().next().unwrap_or(' ')))
}

fn has_dynamic_shell_syntax(raw: &str, tokens: &[Token<'_>]) -> bool {
    if raw.contains("$(") || raw.contains('`') || raw.contains("<<") {
        return true;
    }
    tokens.iter().any(|t| {
        !t.quoted
            && (t.raw.contains('*')
                || t.raw.contains('?')
                || t.raw.contains('[')
                || t.raw.contains('$'))
    })
}

fn is_partial_cat(args: &[Token<'_>]) -> bool {
    args.first()
        .is_some_and(|a| a.raw != "--" && a.raw != "-" && a.raw.starts_with('-'))
}

fn classify_cat_target(target: &str, visible: Visibility) -> ReadClass<&str> {
    if target.is_empty() {
        return ReadClass::UnverifiableRead;
    }
    match visible {
        Visibility::Complete => ReadClass::FullReadCandidate(target),
        Visibility::Truncated | Visibility::Transformed => ReadClass::PartialOrFilteredRead(target),
        Visibility::Unknown => ReadClass::UnverifiableRead,
    }
}

fn cat_literal_target<'a>(args: &[Token<'a>]) -> Option<&'a str> {
    match args {
        [sep, file] if sep.raw == "--" => Some(file.raw),
        [file] if file.raw != "-" => Some(file.raw),
        _ => None,
    }
}

fn classify_tokens<'a>(
    cmd: &'a str,
    tokens: &[Token<'a>],
    visible: Visibility,
) -> ReadClass<&'a str> {
    let Some(first) = tokens.first() else {
        return ReadClass::UnverifiableRead;
    };
    if (first.raw == "cat" && has_unquoted_operator(&tokens[1..]))
        || FILTER_COMMANDS.contains(&first.raw)
    {
        return ReadClass::PartialOrFilteredRead(first.raw);
    }
    if first.raw != "cat" || has_unquoted_operator(tokens) || has_dynamic_shell_syntax(cmd, tokens)
    {
        return ReadClass::UnverifiableRead;
    }
    let args = &tokens[1..];
    if is_partial_cat(args) {
        return ReadClass::PartialOrFilteredRead(first.raw);
    }
    match cat_literal_target(args) {
        Some(target) => classify_cat_target(target, visible),
        None => ReadClass::UnverifiableRead,
    }
}

/// Non-recursively classifies a POSIX shell command string (`THM-RG-01`).
///
/// Only a single `cat [--] <literal>` with exact visibility and verified success produces
/// `FullReadCandidate`. Quoted literals containing `|` remain safe literal filenames.
pub fn classify_shell_command(
    cmd: &str,
    success: Option<bool>,
    visible: Visibility,
) -> ReadClass<&str> {
    if success != Some(true) || cmd.trim().is_empty() || cmd.len() > MAX_SCAN_BYTES {
        return ReadClass::UnverifiableRead;
    }
    let Ok(tokens) = tokenize_shell(cmd) else {
        return ReadClass::UnverifiableRead;
    };
    classify_tokens(cmd, &tokens, visible)
}

/// Immutable origin tag preventing a late pending receipt from firing as unsolicited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeOrigin {
    /// Belongs to a correlated pending load slot.
    PendingLoad,
    /// Unsolicited native read with no retained pending origin.
    Unsolicited,
}

/// Complete evidence bundle required to promote a native read to `Delivered` (`THM-RG-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativePromotionInput<'a> {
    /// Syntax classification produced by `ReadGuard`.
    pub syntax: ReadClass<&'a str>,
    /// Claimed origin tag.
    pub origin: NativeOrigin,
    /// True if a retained `pending_load` origin exists for `(session, gen, tool_id)`.
    pub pending_origin_retained: bool,
    /// True if an active pending slot matches this call.
    pub pending_slot_matches: bool,
    /// Canonical path of the read artifact.
    pub canonical_path: &'a str,
    /// Expected canonical path of the active catalog artifact.
    pub expected_path: &'a str,
    /// Opened file handle ID.
    pub file_handle: u64,
    /// Expected active catalog file handle ID.
    pub expected_handle: u64,
    /// Root ID.
    pub root_id: &'a str,
    /// Expected root ID.
    pub expected_root_id: &'a str,
    /// Active catalog revision/fingerprint.
    pub catalog_version: &'a str,
    /// Expected catalog revision/fingerprint.
    pub expected_catalog_version: &'a str,
    /// Observed UTF-8 byte count.
    pub utf8_bytes: u64,
    /// Expected canonical UTF-8 byte count.
    pub expected_utf8_bytes: u64,
    /// Observed file digest.
    pub digest: &'a str,
    /// Expected file digest.
    pub expected_digest: &'a str,
    /// Host model-visible receipt completeness.
    pub visible: Visibility,
    /// Session generation matches.
    pub generation_matches: bool,
    /// Immutable tool ID is non-empty and matches session origin.
    pub tool_id: &'a str,
}

/// Result of native read promotion verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativePromotionOutcome {
    /// Promote via correlated `PendingLoad` terminal receipt.
    PromotePending,
    /// Promote via unsolicited `NativeReadObserved` receipt.
    PromoteUnsolicited,
    /// Reject promotion; registry remains unchanged.
    Reject,
}

fn identity_matches(input: &NativePromotionInput<'_>) -> bool {
    let syntax_ok =
        matches!(input.syntax, ReadClass::FullReadCandidate(p) if p == input.expected_path);
    syntax_ok
        && input.generation_matches
        && !input.tool_id.is_empty()
        && input.canonical_path == input.expected_path
        && input.file_handle == input.expected_handle
        && input.root_id == input.expected_root_id
}

fn content_matches(input: &NativePromotionInput<'_>) -> bool {
    input.visible == Visibility::Complete
        && input.catalog_version == input.expected_catalog_version
        && input.utf8_bytes == input.expected_utf8_bytes
        && input.utf8_bytes > 0
        && input.digest == input.expected_digest
        && !input.digest.is_empty()
}

/// Verifies every containment, catalog, visibility, and immutable origin predicate (`THM-RG-02`).
pub fn evaluate_native_promotion(input: &NativePromotionInput<'_>) -> NativePromotionOutcome {
    if !identity_matches(input) || !content_matches(input) {
        return NativePromotionOutcome::Reject;
    }
    match input.origin {
        NativeOrigin::PendingLoad
            if input.pending_origin_retained && input.pending_slot_matches =>
        {
            NativePromotionOutcome::PromotePending
        }
        NativeOrigin::Unsolicited
            if !input.pending_origin_retained && !input.pending_slot_matches =>
        {
            NativePromotionOutcome::PromoteUnsolicited
        }
        _ => NativePromotionOutcome::Reject,
    }
}
