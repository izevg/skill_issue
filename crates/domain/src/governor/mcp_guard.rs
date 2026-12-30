//! Pure `ReadGuard` classifier and witness for `PostToolUse` MCP `load_skill` observations.

use crate::identity::{HostIdentity, SessionRef, SkillKey};

use super::read_guard::ReadClass;

/// Normalized facts from a host-authenticated `PostToolUse` MCP `load_skill` observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLoadFacts<'a> {
    /// Verified tool execution success (`Some(true)` iff `!is_error`).
    pub success: Option<bool>,
    /// True when `tool_input` was malformed, unreadable, or had conflicting `skill_id`/`skill_key`.
    pub input_conflict: bool,
    /// True when `tool_input` requested an explicit byte-window selector.
    pub has_range: bool,
    /// True when any host, wrapper, or payload flag signaled truncation.
    pub truncated: bool,
    /// True when the host or any carrier reported a ranged or partial tool result.
    pub ranged_or_partial: bool,
    /// Optional `expected_fingerprint` selector supplied in `tool_input`.
    pub expected_fingerprint: Option<&'a str>,
    /// Reported `load_skill` `offset_bytes`.
    pub offset_bytes: u64,
    /// Reported `load_skill` `next_offset`.
    pub next_offset: Option<u64>,
    /// Reported `load_skill` `returned_bytes`.
    pub returned_bytes: u64,
    /// Reported `load_skill` `total_bytes`.
    pub total_bytes: u64,
    /// Actual UTF-8 byte length of the observed `content` string.
    pub content_bytes: u64,
    /// Cryptographic SHA-256 computed over `content.as_bytes()` (`"sha256:..."`).
    pub computed_digest: &'a str,
    /// `file_sha256` reported in the `load_skill` response payload.
    pub reported_digest: &'a str,
    /// `content_fingerprint` reported in the `load_skill` response payload.
    pub reported_fingerprint: &'a str,
    /// `scope_root_id` reported in the `load_skill` response payload.
    pub reported_root_id: &'a str,
    /// `skill_id` reported in the `load_skill` response payload.
    pub reported_skill_id: &'a str,
    /// `schema_version` reported in the `load_skill` response payload.
    pub schema_version: &'a str,
    /// Active winning catalog key for the session project.
    pub expected_key: &'a SkillKey,
    /// Expected active catalog canonical file digest (`"sha256:..."`).
    pub expected_digest: &'a str,
    /// Expected active catalog canonical UTF-8 byte count.
    pub expected_bytes: u64,
    /// Host-authenticated session reference.
    pub session: &'a SessionRef,
    /// Immutable host tool-use identifier.
    pub tool_id: &'a str,
}

/// Proof-carrying witness constructed only by `verify_mcp_load_promotion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedMcpLoadWitness {
    session: SessionRef,
    skill_key: SkillKey,
    utf8_bytes: u64,
    digest: String,
    tool_id: String,
}

impl VerifiedMcpLoadWitness {
    /// Verified host-authenticated session reference.
    pub fn session(&self) -> &SessionRef {
        &self.session
    }

    /// Verified active scoped skill key.
    pub fn skill_key(&self) -> &SkillKey {
        &self.skill_key
    }

    /// Verified canonical UTF-8 byte count.
    pub fn utf8_bytes(&self) -> u64 {
        self.utf8_bytes
    }

    /// Verified canonical file SHA-256 digest.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Verified host tool-use identifier.
    pub fn tool_id(&self) -> &str {
        &self.tool_id
    }
}

/// Honest non-delivered disposition when full cryptographic verification is unavailable or fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpDegradedDisposition {
    /// Response bytes absent and no error, truncation, or range selector -> `load_requested`.
    Pending,
    /// Explicit tool failure -> `unknown` (`Failed`).
    Failed,
    /// Truncated, ranged, partial, or cryptographically unverified response -> `unknown` (`Partial`).
    Partial,
    /// Unusable identity or conflicting input -> `NoOp`.
    Ignore,
}

/// Inputs for classifying a degraded MCP `load_skill` observation that did not verify full bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpDegradedFacts<'a> {
    /// True when `tool_input` was malformed or contained conflicting `skill_id`/`skill_key`.
    pub input_conflict: bool,
    /// True when the tool invocation or response reported an error.
    pub is_error: bool,
    /// True when `tool_input` requested an explicit byte-window selector.
    pub has_range: bool,
    /// True when any host, wrapper, or payload flag signaled truncation.
    pub truncated: bool,
    /// True when the host or any carrier reported a ranged or partial tool result.
    pub ranged_or_partial: bool,
    /// True when a non-null `tool_response` / `tool_result` was present in the hook payload.
    pub has_raw_response: bool,
    /// Immutable host tool-use identifier.
    pub tool_id: &'a str,
}

fn is_partial_mcp_load(facts: &McpLoadFacts<'_>) -> bool {
    facts.has_range
        || facts.truncated
        || facts.ranged_or_partial
        || facts.offset_bytes != 0
        || facts.next_offset.is_some()
}

fn identity_and_schema_ok(facts: &McpLoadFacts<'_>) -> bool {
    facts.success == Some(true)
        && !facts.input_conflict
        && facts.schema_version == "1"
        && !facts.tool_id.trim().is_empty()
        && facts.session.validate().is_ok()
        && facts.expected_key.is_valid()
}

fn bytes_and_digest_match(facts: &McpLoadFacts<'_>) -> bool {
    facts.expected_bytes > 0
        && facts.content_bytes == facts.expected_bytes
        && facts.total_bytes == facts.expected_bytes
        && facts.returned_bytes == facts.expected_bytes
        && !facts.expected_digest.is_empty()
        && facts.computed_digest == facts.expected_digest
        && facts.reported_digest == facts.expected_digest
}

fn catalog_identity_match(facts: &McpLoadFacts<'_>) -> bool {
    facts.reported_fingerprint == facts.expected_key.version_hash
        && facts
            .expected_fingerprint
            .is_none_or(|pinned| pinned == facts.expected_key.version_hash)
        && facts.reported_root_id == facts.expected_key.scope_root_id
        && facts.reported_skill_id == facts.expected_key.skill_id
}

/// Classifies an MCP `load_skill` `PostToolUse` observation under `ReadGuard` (`THM-RG-01/02`).
pub fn classify_mcp_load<'a>(facts: &McpLoadFacts<'a>) -> ReadClass<&'a str> {
    if is_partial_mcp_load(facts) {
        return ReadClass::PartialOrFilteredRead(facts.reported_skill_id);
    }
    if !identity_and_schema_ok(facts)
        || !bytes_and_digest_match(facts)
        || !catalog_identity_match(facts)
    {
        return ReadClass::UnverifiableRead;
    }
    ReadClass::FullReadCandidate(facts.reported_skill_id)
}

/// Verifies all full-content invariants and mints a `VerifiedMcpLoadWitness`.
pub fn verify_mcp_load_promotion(facts: &McpLoadFacts<'_>) -> Option<VerifiedMcpLoadWitness> {
    if !matches!(classify_mcp_load(facts), ReadClass::FullReadCandidate(_)) {
        return None;
    }
    Some(VerifiedMcpLoadWitness {
        session: facts.session.clone(),
        skill_key: facts.expected_key.clone(),
        utf8_bytes: facts.expected_bytes,
        digest: facts.computed_digest.to_string(),
        tool_id: facts.tool_id.to_string(),
    })
}

/// Classifies a non-verified MCP `load_skill` observation into an honest non-delivered state.
pub fn classify_mcp_degraded(facts: McpDegradedFacts<'_>) -> McpDegradedDisposition {
    if facts.input_conflict || facts.tool_id.trim().is_empty() {
        return McpDegradedDisposition::Ignore;
    }
    if facts.is_error {
        return McpDegradedDisposition::Failed;
    }
    if facts.has_range || facts.truncated || facts.ranged_or_partial || facts.has_raw_response {
        return McpDegradedDisposition::Partial;
    }
    McpDegradedDisposition::Pending
}

fn fnv1a_framed(mut state: u64, bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    for byte in (bytes.len() as u64).to_be_bytes() {
        state ^= u64::from(byte);
        state = state.wrapping_mul(PRIME);
    }
    for &byte in bytes {
        state ^= u64::from(byte);
        state = state.wrapping_mul(PRIME);
    }
    state
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Derives a generation-independent non-zero 63-bit invocation ID for replay-safe correlation.
///
/// Excluding generation guarantees that replaying the identical `tool_id` after compaction
/// collides with the original `RequestLoad` receipt instead of creating a fresh load.
pub fn derive_mcp_invocation_id(session: &SessionRef, tool_id: &str) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    let (host_tag, host_id) = match &session.key.host {
        HostIdentity::Root(id) => (b"root".as_slice(), id.as_str()),
        HostIdentity::Child(id) => (b"child".as_slice(), id.as_str()),
    };
    let mut hash = fnv1a_framed(OFFSET_BASIS, b"mcp-posttooluse-v1");
    hash = fnv1a_framed(hash, session.key.harness.canonical_id().as_bytes());
    hash = fnv1a_framed(hash, host_tag);
    hash = fnv1a_framed(hash, host_id.as_bytes());
    hash = fnv1a_framed(hash, session.scope.project_root.as_bytes());
    hash = fnv1a_framed(hash, session.scope.worktree_id.as_bytes());
    hash = fnv1a_framed(hash, tool_id.as_bytes());
    (splitmix64(hash) & (i64::MAX as u64)) | 1
}
