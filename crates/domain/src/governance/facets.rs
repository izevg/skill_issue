//! Non-evicting advisory facets (`role`, `domain`, `scope_tier`) for library navigation.
//!
//! Facets are strictly descriptive metadata. They never alter Stage 1 eligibility,
//! `workflow_only` flags, or lexical winner ordering.

mod infer;

pub use crate::safety::skill_doc::{
    MAX_DOMAIN_CHARS, MAX_ROLE_CHARS, MAX_ROLES_PER_ENTRY, normalize_domain, normalize_roles,
};
pub use infer::{DomainInferenceInput, infer_advisory_domain};

/// Reviewed canonical default domains (open vocabulary; custom/unknown values remain allowed).
pub const CANONICAL_DOMAINS: &[&str] = &[
    "frontend",
    "backend",
    "architecture",
    "testing",
    "devops",
    "security",
    "data",
    "docs",
    "workflow",
    "finance",
    "research",
];

/// Computed scope tier derived solely from a root's `scope_kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ScopeTier {
    /// User-global skill root (`~/.agents`).
    Global,
    /// Configured additive extra root.
    Extra,
    /// Project-scoped root.
    Project,
}

wire_enum!(ScopeTier {
    Global => "global",
    Extra => "extra",
    Project => "project",
});

/// Advisory facets attached to a catalog skill record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFacets {
    /// Optional multi-valued descriptive roles (never written into `workflow` tag).
    pub roles: Vec<String>,
    /// Optional open-vocabulary domain label.
    pub domain: Option<String>,
    /// Computed scope tier derived from `scope_kind`.
    pub scope_tier: ScopeTier,
}

/// True when `domain` is one of the reviewed canonical defaults.
pub fn is_canonical_domain(domain: &str) -> bool {
    CANONICAL_DOMAINS.contains(&domain)
}
