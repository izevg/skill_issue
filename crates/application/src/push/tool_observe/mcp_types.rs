//! Data types for host-authenticated `PostToolUse` MCP `load_skill` observations.

use crate::ports::LibraryFsPort;
use skill_issue_domain::session::{DeliveryChannel, SessionRef, SkillKey};

/// Immutable invocation envelope supplied by the authenticated launcher.
/// The session includes harness, root or child, project, worktree and original generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpInvocation {
    /// Original session reference, never refreshed on retry.
    pub session: SessionRef,
    /// Host tool-use ID.
    pub tool_id: String,
    /// Server invocation for bound loads, absent for gateway loads.
    pub bound_id: Option<u64>,
    /// Independently identified delivery transport.
    pub channel: DeliveryChannel,
    /// Scoped identity including the catalog fingerprint.
    pub key: SkillKey,
    /// Original authenticated event timestamp.
    pub event_ts_ms: i64,
}

/// Private bridge callback after insertion. No wire deserializer or CLI flag issues receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpVisibilityReceipt {
    pub(super) invocation: McpInvocation,
    pub(super) digest: String,
    pub(super) bytes: u64,
    pub(super) whole_untransformed: bool,
    pub(super) receipt_ts_ms: i64,
}

impl McpVisibilityReceipt {
    /// The trusted host must supply the actual model-visible bytes and its immutable launch
    /// record independently of hook stdin. Never pass response or preview bytes as evidence.
    pub fn from_verified_insertion(
        fs: &dyn LibraryFsPort,
        invocation: McpInvocation,
        visible: &str,
        whole_untransformed: bool,
        receipt_ts_ms: i64,
    ) -> Self {
        Self {
            invocation,
            digest: format!("sha256:{}", fs.sha256_hex(visible.as_bytes())),
            bytes: visible.len() as u64,
            whole_untransformed,
            receipt_ts_ms,
        }
    }
}

/// Parsed canonical `schema_version: "1"` `load_skill` JSON payload observed in `PostToolUse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLoadPayload {
    /// Schema version string (`"1"`).
    pub schema_version: String,
    /// Session binding mode emitted by `load_skill` (`"bound"` or `"unbound"`).
    pub session_binding: String,
    /// Bound context generation emitted by `load_skill` (`Some` iff bound).
    pub context_generation: Option<u64>,
    /// Catalog scope root ID returned by `load_skill`.
    pub scope_root_id: String,
    /// Stable skill ID returned by `load_skill`.
    pub skill_id: String,
    /// Verbatim UTF-8 `SKILL.md` content returned by `load_skill`.
    pub content: String,
    /// Catalog content fingerprint (`"sha256:..."`).
    pub content_fingerprint: String,
    /// Canonical file SHA-256 (`"sha256:..."`).
    pub file_sha256: String,
    /// Total canonical UTF-8 byte count reported by `load_skill`.
    pub total_bytes: u64,
    /// Byte offset reported by `load_skill`.
    pub offset_bytes: u64,
    /// Returned UTF-8 byte count reported by `load_skill`.
    pub returned_bytes: u64,
    /// Optional continuation byte offset (`None` iff explicit `null` at EOF).
    pub next_offset: Option<u64>,
    /// Truncation flag reported by `load_skill`.
    pub truncated: bool,
    /// Bound invocation ID when `load_skill` ran in bound mode (`None` behind shared gateway).
    pub invocation_id: Option<u64>,
}

/// Normalized `PostToolUse` observation of an MCP `load_skill` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLoadSkillObservation {
    /// Optional `skill_id` or `skill_key` supplied in `tool_input`.
    pub requested_skill: Option<String>,
    /// Optional `expected_fingerprint` selector supplied in `tool_input`.
    pub expected_fingerprint: Option<String>,
    /// True when `tool_input` was malformed, unreadable, or had conflicting `skill_id`/`skill_key`.
    pub input_conflict: bool,
    /// True when `tool_input` contained `offset_bytes` or `max_bytes`.
    pub has_range: bool,
    /// True when the hook payload or any MCP response carrier signaled an error.
    pub is_error: bool,
    /// Host or wrapper truncation flag, if reported.
    pub truncated: Option<bool>,
    /// Host or wrapper ranged/partial flag, if reported.
    pub ranged_or_partial: Option<bool>,
    /// True when a non-null `tool_response` / `tool_result` was present in the hook payload.
    pub has_raw_response: bool,
    /// Parsed `load_skill` response payload when extraction succeeded cleanly.
    pub response: Option<McpLoadPayload>,
    /// Non-secret parse/normalization diagnostic when input or response was malformed.
    pub diagnostic: Option<&'static str>,
}
