//! Portable third-party alias overlay types, two-tier evidence status, and quarantine codes.

mod compile;

use std::collections::{BTreeMap, BTreeSet};

use crate::identity::{encode_length_framed, is_valid_slug};

pub use compile::compile_overlay;

/// Supported schema version for central `aliases.toml` and portable export bundles.
pub const OVERLAY_SCHEMA_VERSION: u32 = 1;
/// Maximum number of aliases allowed per overlay entry.
pub const MAX_ALIASES_PER_ENTRY: usize = 32;
/// Maximum Unicode scalar values per individual alias phrase.
pub const MAX_ALIAS_CHARS: usize = 80;
/// Frozen Stage 1 lexical rules preimage hashed to produce `rules_digest`.
pub const STAGE1_RULES_PREIMAGE: &[u8] =
    b"stage1-rules-v1:weights=8,3,5,4,1:tokenizer=unicode61_rd2:synonyms=v1";

/// Persisted two-tier local operator approval status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EvidenceStatus {
    /// Operator explicitly reviewed and approved locally without independent replay verification.
    OperatorReviewedUntested,
    /// Operator approved after a passing independent local replay pinned to exact digests.
    LocalReplayVerified,
}

wire_enum!(EvidenceStatus {
    OperatorReviewedUntested => "operator_reviewed_untested",
    LocalReplayVerified => "local_replay_verified",
});

/// Runtime evaluated evidence status after checking pinned digests for staleness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EffectiveEvidenceStatus {
    /// Operator reviewed without replay verification.
    OperatorReviewedUntested,
    /// All four pinned digests match current live corpus, rules, alias, and test-set digests.
    LocalReplayVerified,
    /// Recorded `local_replay_verified` pins no longer match live digests (invalidated).
    StaleUnverified,
}

wire_enum!(EffectiveEvidenceStatus {
    OperatorReviewedUntested => "operator_reviewed_untested",
    LocalReplayVerified => "local_replay_verified",
    StaleUnverified => "stale_unverified",
});

/// Overlay status projected onto a catalog skill row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OverlayStatus {
    /// No overlay entry targets this skill.
    None,
    /// Valid non-quarantined overlay entry is active in FTS5.
    Active,
    /// Overlay entry targeting this skill failed validation and was quarantined.
    Quarantined,
}

wire_enum!(OverlayStatus {
    None => "none",
    Active => "active",
    Quarantined => "quarantined",
});

/// Pinned digests required for `EvidenceStatus::LocalReplayVerified`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvidencePins {
    pub corpus_digest: Option<String>,
    pub rules_digest: Option<String>,
    pub alias_digest: Option<String>,
    pub test_set_digest: Option<String>,
}

/// Current live digests against which `LocalReplayVerified` pins are validated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverlayContextDigests {
    pub corpus_digest: String,
    pub rules_digest: String,
    pub test_set_digest: Option<String>,
}

/// Single unverified overlay entry loaded from central `aliases.toml` or an import file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasOverlayEntry {
    pub namespace: String,
    pub skill_id: String,
    pub expected_text_digest: String,
    pub aliases: Vec<String>,
    pub roles: Vec<String>,
    pub domain: Option<String>,
    pub evidence_status: EvidenceStatus,
    pub approved_at_ms: u64,
    pub pins: EvidencePins,
}

/// Parsed central alias overlay document (`schema_version = 1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasOverlayFile {
    pub schema_version: u32,
    pub entries: Vec<AliasOverlayEntry>,
    /// Per-entry decode failures isolated at the wire boundary so valid siblings still compile.
    pub malformed_entries: Vec<QuarantinedAliasEntry>,
}

impl Default for AliasOverlayFile {
    fn default() -> Self {
        Self {
            schema_version: OVERLAY_SCHEMA_VERSION,
            entries: Vec::new(),
            malformed_entries: Vec::new(),
        }
    }
}

/// Mapping from a configured portable namespace to one local trusted root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceBinding {
    pub namespace: String,
    pub scope_root_id: String,
}

/// Live skill identity and `SKILL.md` UTF-8 text digest used during overlay compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSkillDigest {
    pub scope_root_id: String,
    pub skill_id: String,
    pub text_digest: String,
}

/// Exact diagnostic reason an overlay entry was quarantined and excluded from FTS5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(usize)]
pub enum QuarantineReason {
    UnsupportedSchemaVersion = 0,
    InvalidNamespace = 1,
    UnmappedNamespace = 2,
    AmbiguousNamespace = 3,
    InvalidSkillId = 4,
    MissingSkill = 5,
    DuplicateEntryKey = 6,
    InvalidTextDigest = 7,
    TextDigestMismatch = 8,
    InvalidAliases = 9,
    InvalidFacets = 10,
    InvalidApproval = 11,
    MalformedEntry = 12,
}

const QUARANTINE_WIRE_CODES: [&str; 13] = [
    "UNSUPPORTED_SCHEMA_VERSION",
    "INVALID_NAMESPACE",
    "UNMAPPED_NAMESPACE",
    "AMBIGUOUS_NAMESPACE",
    "INVALID_SKILL_ID",
    "MISSING_SKILL",
    "DUPLICATE_ENTRY_KEY",
    "INVALID_TEXT_DIGEST",
    "TEXT_DIGEST_MISMATCH",
    "INVALID_ALIASES",
    "INVALID_FACETS",
    "INVALID_APPROVAL",
    "MALFORMED_ENTRY",
];

impl QuarantineReason {
    /// Stable uppercase wire code for governance reports and API payloads.
    pub const fn wire_code(&self) -> &'static str {
        QUARANTINE_WIRE_CODES[*self as usize]
    }
}

/// Validated, active overlay entry bound to a unique local root and matching `text_digest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledAliasEntry {
    pub namespace: String,
    pub scope_root_id: String,
    pub skill_id: String,
    pub expected_text_digest: String,
    pub aliases: Vec<String>,
    pub roles: Vec<String>,
    pub domain: Option<String>,
    pub evidence_status: EffectiveEvidenceStatus,
    pub approved_at_ms: u64,
    pub alias_digest: String,
}

/// Quarantined overlay entry excluded from FTS5 compilation with exact diagnostic cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedAliasEntry {
    pub namespace: String,
    pub scope_root_id: Option<String>,
    pub skill_id: String,
    pub reason: QuarantineReason,
    pub message: String,
}

/// Result of compiling a central alias overlay against live trusted roots and skill digests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayCompilation {
    pub schema_version: u32,
    pub active: BTreeMap<(String, String), CompiledAliasEntry>,
    pub quarantined: Vec<QuarantinedAliasEntry>,
    pub ambiguous_namespaces: BTreeMap<String, Vec<String>>,
    pub alias_set_digest: String,
}

/// Validates a portable namespace name against `[a-z0-9][a-z0-9._-]{0,63}`.
pub fn is_valid_namespace(ns: &str) -> bool {
    is_valid_slug(ns, 64)
}

/// Validates a lowercase `sha256:<64 hex>` digest string.
pub fn is_valid_sha256_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Validates and deduplicates overlay aliases (non-empty, bounded count & length, no control chars).
pub fn normalize_aliases(raw: &[String]) -> Option<Vec<String>> {
    if raw.is_empty() {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        let len = trimmed.chars().count();
        if len == 0 || len > MAX_ALIAS_CHARS || trimmed.chars().any(char::is_control) {
            return None;
        }
        if seen.insert(trimmed.to_lowercase()) {
            out.push(trimmed.to_owned());
            if out.len() > MAX_ALIASES_PER_ENTRY {
                return None;
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Canonical length-framed byte payload for one entry's alias list digest.
pub fn canonical_entry_alias_payload(aliases: &[String]) -> Vec<u8> {
    let mut sorted: Vec<String> = aliases.iter().map(|a| a.to_lowercase()).collect();
    sorted.sort();
    let mut out = Vec::new();
    encode_length_framed(&mut out, b"alias-entry-v1");
    out.extend_from_slice(&(sorted.len() as u64).to_be_bytes());
    for alias in sorted {
        encode_length_framed(&mut out, alias.as_bytes());
    }
    out
}

/// Canonical length-framed byte payload for the live skill corpus digest.
pub fn canonical_corpus_payload(skills: &[LiveSkillDigest]) -> Vec<u8> {
    let mut sorted: Vec<_> = skills
        .iter()
        .map(|s| {
            (
                s.scope_root_id.as_str(),
                s.skill_id.as_str(),
                s.text_digest.as_str(),
            )
        })
        .collect();
    sorted.sort();
    let mut out = Vec::new();
    encode_length_framed(&mut out, b"corpus-text-v1");
    out.extend_from_slice(&(sorted.len() as u64).to_be_bytes());
    for (root, skill, digest) in sorted {
        encode_length_framed(&mut out, root.as_bytes());
        encode_length_framed(&mut out, skill.as_bytes());
        encode_length_framed(&mut out, digest.as_bytes());
    }
    out
}

/// Canonical length-framed byte payload for the compiled active `alias_set_digest`.
pub fn canonical_alias_set_payload(
    active: &BTreeMap<(String, String), CompiledAliasEntry>,
) -> Vec<u8> {
    let mut out = Vec::new();
    encode_length_framed(&mut out, b"alias-set-v1");
    out.extend_from_slice(&(active.len() as u64).to_be_bytes());
    for entry in active.values() {
        encode_length_framed(&mut out, entry.scope_root_id.as_bytes());
        encode_length_framed(&mut out, entry.skill_id.as_bytes());
        encode_length_framed(&mut out, entry.expected_text_digest.as_bytes());
        encode_length_framed(&mut out, entry.alias_digest.as_bytes());
    }
    out
}
