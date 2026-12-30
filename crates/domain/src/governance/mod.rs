//! Pure local governance models: advisory facets, portable alias overlay, and collision audit.

macro_rules! wire_enum {
    ($name:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        impl $name {
            /// Returns the stable lowercase wire string for this value.
            pub const fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)+
                }
            }

            /// Parses a stable lowercase wire string.
            pub fn parse(raw: &str) -> Option<Self> {
                match raw {
                    $($wire => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

pub mod audit;
pub mod facets;
pub mod overlay;

pub use audit::{
    AuditSkillInput, CollisionCandidate, CollisionRelation, HygieneCodeGroup, HygieneSummary,
    aggregate_hygiene, detect_scope_collisions,
};
pub use facets::{
    CANONICAL_DOMAINS, DomainInferenceInput, MAX_DOMAIN_CHARS, MAX_ROLE_CHARS, MAX_ROLES_PER_ENTRY,
    ScopeTier, SkillFacets, infer_advisory_domain, is_canonical_domain, normalize_domain,
    normalize_roles,
};
pub use overlay::{
    AliasOverlayEntry, AliasOverlayFile, CompiledAliasEntry, EffectiveEvidenceStatus, EvidencePins,
    EvidenceStatus, LiveSkillDigest, MAX_ALIAS_CHARS, MAX_ALIASES_PER_ENTRY, NamespaceBinding,
    OVERLAY_SCHEMA_VERSION, OverlayCompilation, OverlayContextDigests, OverlayStatus,
    QuarantineReason, QuarantinedAliasEntry, STAGE1_RULES_PREIMAGE, canonical_alias_set_payload,
    canonical_corpus_payload, canonical_entry_alias_payload, compile_overlay, is_valid_namespace,
    is_valid_sha256_digest, normalize_aliases,
};
