//! Typed application-level error taxonomy aligned with CLI/MCP exit codes.

use skill_issue_domain::DomainError;
use thiserror::Error;

/// Unified application error returned by ports and use cases.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ApplicationError {
    /// Error propagated from pure domain validation.
    #[error("domain error: {0}")]
    Domain(#[from] DomainError),
    /// Mandatory `SYSTEMONE_MODEL_URL` or credential config missing or invalid.
    #[error("scorer config invalid: {0}")]
    ScorerConfigInvalid(String),
    /// Mandatory `SYSTEMONE_MODEL_PIN` missing, empty, or floating.
    #[error("scorer model pin missing or invalid: {0}")]
    ScorerModelPinMissing(String),
    /// Local outbound privacy policy blocked request before cache or HTTP.
    #[error("privacy policy blocked: {0}")]
    PrivacyPolicyBlocked(String),
    /// Transport policy denied redirect, non-loopback HTTP, or TLS verification.
    #[error("scorer transport policy denied: {0}")]
    ScorerTransportPolicyDenied(String),
    /// Upstream HTTP 401/403 or active auth-origin breaker denial.
    #[error("scorer auth failed: {0}")]
    ScorerAuthFailed(String),
    /// Scorer unavailable for a typed reason such as `invocation_budget` or `noul_unsupported`.
    #[error("scorer unavailable ({reason}): {detail}")]
    ScorerUnavailable {
        /// Machine-readable reason identifier.
        reason: String,
        /// Human-readable English detail.
        detail: String,
    },
    /// Requested skill ID was not found in active catalog scope.
    #[error("skill not found: {0}")]
    SkillNotFound(String),
    /// Requested skill resource or heading section was not found.
    #[error("resource not found: {0}")]
    ResourceNotFound(String),
    /// Section selector matched multiple reference files identically.
    #[error("ambiguous resource section: {section}")]
    AmbiguousResource {
        /// Requested heading section.
        section: String,
        /// Sorted candidate relative paths.
        candidates: Vec<String>,
    },
    /// Path traversal, symlink escape/loop, depth limit, or permission denial.
    #[error("containment violation ({code}): {detail}")]
    ContainmentDenied {
        /// Canonical machine-readable violation code.
        code: &'static str,
        /// Human-readable English detail.
        detail: String,
    },
    /// Invalid CLI, MCP, or use-case arguments.
    #[error("invalid arguments: {0}")]
    InvalidArgs(String),
    /// Staged content fingerprint did not match expected snapshot.
    #[error("fingerprint mismatch for {0}")]
    FingerprintMismatch(String),
    /// Platform lacks conditional replacement; operator confirmation required.
    #[error("guarded write required: {0}")]
    GuardedWriteRequired(String),
    /// Target pre-image or parent directory identity changed before write.
    #[error("pre-image mismatch: {0}")]
    PreImageMismatch(String),
    /// Target post-image failed verification after write.
    #[error("post-image mismatch: {0}")]
    PostImageMismatch(String),
    /// A failed catalog refresh could not be compensated using the durable overlay backup.
    #[error(
        "overlay publication failed ({refresh}); restore failed ({restore}); recovery backup {backup_id}"
    )]
    OverlayRecovery {
        backup_id: String,
        refresh: Box<Self>,
        restore: Box<Self>,
    },
    /// Durable state store is unavailable or locked.
    #[error("store unavailable: {0}")]
    StoreUnavailable(String),
    /// Durable state store failed integrity checks.
    #[error("store corrupt: {0}")]
    StoreCorrupt(String),
    /// Session binding claim conflicted with verified channel identity.
    #[error("session binding conflict: {0}")]
    SessionBindingConflict(String),
    /// Self-update check, download, verification, or install failed.
    #[error("update failed: {0}")]
    UpdateFailed(String),
    /// Underlying filesystem or adapter I/O failure.
    #[error("io error: {0}")]
    IoError(String),
}
