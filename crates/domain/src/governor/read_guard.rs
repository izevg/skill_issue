//! Pure non-recursive `ReadGuard` classifier and proof-carrying native witness (`THM-RG-01`..`02`).

use crate::identity::{SessionRef, SkillKey};

/// Maximum input byte length permitted by the non-recursive scanner (inclusive).
pub const MAX_SCAN_BYTES: usize = 16_384;
/// Maximum shell token count permitted by the non-recursive scanner (inclusive).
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuoteKind {
    Unquoted,
    Single,
    Double,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token<'a> {
    raw: &'a str,
    quote: QuoteKind,
}

fn scan_single_quoted<'a>(bytes: &[u8], src: &'a str, start: usize) -> Option<(&'a str, usize)> {
    let mut idx = start + 1;
    while idx < bytes.len() {
        if bytes[idx] == b'\'' {
            return Some((&src[start + 1..idx], idx + 1));
        }
        idx += 1;
    }
    None
}

fn scan_double_quoted<'a>(bytes: &[u8], src: &'a str, start: usize) -> Option<(&'a str, usize)> {
    let mut idx = start + 1;
    let mut escaped = false;
    while idx < bytes.len() {
        let b = bytes[idx];
        if !escaped && (b == b'$' || b == b'`') {
            return None;
        }
        if b == b'\\' && !escaped {
            escaped = true;
            idx += 1;
            continue;
        }
        if b == b'"' && !escaped {
            return Some((&src[start + 1..idx], idx + 1));
        }
        escaped = false;
        idx += 1;
    }
    None
}

fn is_horizontal_ws(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

fn is_token_boundary(b: u8) -> bool {
    is_horizontal_ws(b) || SHELL_OPERATORS.contains(&(b as char))
}

fn scan_next_token<'a>(cmd: &'a str, bytes: &[u8], idx: usize) -> Result<(Token<'a>, usize), ()> {
    let b = bytes[idx];
    if SHELL_OPERATORS.contains(&(b as char)) {
        return Ok((
            Token {
                raw: &cmd[idx..idx + 1],
                quote: QuoteKind::Unquoted,
            },
            idx + 1,
        ));
    }
    if b == b'\'' {
        let (inner, next) = scan_single_quoted(bytes, cmd, idx).ok_or(())?;
        return Ok((
            Token {
                raw: inner,
                quote: QuoteKind::Single,
            },
            next,
        ));
    }
    if b == b'"' {
        let (inner, next) = scan_double_quoted(bytes, cmd, idx).ok_or(())?;
        return Ok((
            Token {
                raw: inner,
                quote: QuoteKind::Double,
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
            quote: QuoteKind::Unquoted,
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
        if is_horizontal_ws(bytes[idx]) {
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

fn has_pipe_or_redirect(tokens: &[Token<'_>]) -> bool {
    tokens
        .iter()
        .any(|t| t.quote == QuoteKind::Unquoted && matches!(t.raw, "|" | ">" | "<"))
}

fn has_command_separator(tokens: &[Token<'_>]) -> bool {
    tokens
        .iter()
        .any(|t| t.quote == QuoteKind::Unquoted && matches!(t.raw, ";" | "&" | "\n" | "`"))
}

fn has_unquoted_expansion(tokens: &[Token<'_>]) -> bool {
    tokens.iter().any(|t| {
        t.quote == QuoteKind::Unquoted
            && (t.raw.contains('*')
                || t.raw.contains('?')
                || t.raw.contains('[')
                || t.raw.contains('$')
                || t.raw.contains('~')
                || t.raw.contains('`'))
    })
}

fn is_partial_cat(args: &[Token<'_>]) -> bool {
    args.first()
        .is_some_and(|a| a.raw != "--" && a.raw != "-" && a.raw.starts_with('-'))
}

fn cat_literal_target<'a>(args: &[Token<'a>]) -> Option<&'a str> {
    let file = match args {
        [sep, file] if sep.raw == "--" => file,
        [file] if file.raw != "--" => file,
        _ => return None,
    };
    (file.raw != "-").then_some(file.raw)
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

fn is_disallowed_shell_shape(tokens: &[Token<'_>]) -> bool {
    has_command_separator(tokens) || has_unquoted_expansion(tokens)
}

fn classify_tokens<'a>(tokens: &[Token<'a>], visible: Visibility) -> ReadClass<&'a str> {
    let Some(first) = tokens.first() else {
        return ReadClass::UnverifiableRead;
    };
    if is_disallowed_shell_shape(tokens) {
        return ReadClass::UnverifiableRead;
    }
    if (first.raw == "cat" && has_pipe_or_redirect(&tokens[1..]))
        || FILTER_COMMANDS.contains(&first.raw)
    {
        return ReadClass::PartialOrFilteredRead(first.raw);
    }
    if first.raw != "cat" || has_pipe_or_redirect(tokens) {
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
/// Newlines are treated as command separators (`UnverifiableRead`). Single-quoted tokens
/// remain literal; double-quoted unescaped `$`/`` ` `` expansions are rejected; stdin `-`
/// is rejected both before and after `--`.
pub fn classify_shell_command(
    cmd: &str,
    success: Option<bool>,
    visible: Visibility,
) -> ReadClass<&str> {
    if success != Some(true) || cmd.is_empty() || cmd.len() > MAX_SCAN_BYTES {
        return ReadClass::UnverifiableRead;
    }
    let Ok(tokens) = tokenize_shell(cmd) else {
        return ReadClass::UnverifiableRead;
    };
    classify_tokens(&tokens, visible)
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
    /// Authenticated receipt session, including harness namespace and generation.
    pub session: &'a SessionRef,
    /// Scoped skill identified by the authenticated receipt.
    pub scoped_skill_key: &'a SkillKey,
    /// Immutable time of the authenticated model-visible receipt.
    pub receipt_ts_ms: i64,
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

/// Proof-carrying witness constructed ONLY by `verify_native_promotion`.
///
/// Required by both native delivery branches in `SessionRegistry` (`THM-RG-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedNativeReadWitness {
    session: SessionRef,
    scoped_skill_key: SkillKey,
    receipt_ts_ms: i64,
    origin: NativeOrigin,
    tool_id: String,
    catalog_version: String,
    utf8_bytes: u64,
    digest: String,
    file_handle: u64,
}

impl VerifiedNativeReadWitness {
    /// Checks the immutable receipt identity against the live delivery target.
    pub fn matches_receipt(&self, target: &SessionRef, key: &SkillKey, ts_ms: i64) -> bool {
        self.session == *target && self.scoped_skill_key == *key && self.receipt_ts_ms == ts_ms
    }

    /// Verified origin branch (`PendingLoad` vs `Unsolicited`).
    pub fn origin(&self) -> NativeOrigin {
        self.origin
    }

    /// Verified immutable host tool-use identifier.
    pub fn tool_id(&self) -> &str {
        &self.tool_id
    }

    /// Verified active catalog fingerprint/version.
    pub fn catalog_version(&self) -> &str {
        &self.catalog_version
    }

    /// Verified canonical UTF-8 byte count.
    pub fn utf8_bytes(&self) -> u64 {
        self.utf8_bytes
    }

    /// Verified file content digest.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Verified opened file handle ID.
    pub fn file_handle(&self) -> u64 {
        self.file_handle
    }
}

fn identity_matches(input: &NativePromotionInput<'_>) -> bool {
    let syntax_ok =
        matches!(input.syntax, ReadClass::FullReadCandidate(p) if p == input.expected_path);
    syntax_ok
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

fn receipt_identity_matches(input: &NativePromotionInput<'_>) -> bool {
    input.session.validate().is_ok()
        && input.scoped_skill_key.is_valid()
        && input.scoped_skill_key.version_hash == input.catalog_version
        && input.scoped_skill_key.scope_root_id == input.root_id
        && input.receipt_ts_ms >= 0
}

/// Evaluates native promotion classification without producing a witness.
pub fn evaluate_native_promotion(input: &NativePromotionInput<'_>) -> NativePromotionOutcome {
    if !identity_matches(input) || !content_matches(input) || !receipt_identity_matches(input) {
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

/// Verifies all native promotion invariants and mints a `VerifiedNativeReadWitness`.
pub fn verify_native_promotion(
    input: &NativePromotionInput<'_>,
) -> Option<VerifiedNativeReadWitness> {
    let outcome = evaluate_native_promotion(input);
    if outcome == NativePromotionOutcome::Reject {
        return None;
    }
    Some(VerifiedNativeReadWitness {
        session: input.session.clone(),
        scoped_skill_key: input.scoped_skill_key.clone(),
        receipt_ts_ms: input.receipt_ts_ms,
        origin: input.origin,
        tool_id: input.tool_id.to_string(),
        catalog_version: input.catalog_version.to_string(),
        utf8_bytes: input.utf8_bytes,
        digest: input.digest.to_string(),
        file_handle: input.file_handle,
    })
}
