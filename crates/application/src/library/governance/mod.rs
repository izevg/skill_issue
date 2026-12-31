//! Local governance use cases: overlay compilation, guarded alias management, and offline audit.

pub mod aliases;
pub mod audit;
pub mod compile;
pub mod health;

pub use aliases::{
    AliasApplyGuard, AliasApplyOutcome, AliasPlanReport, AliasStatusReport, AliasUpsertInput,
    AliasesDeps, apply_alias_import, apply_alias_upsert, export_alias_overlay, overlay_status,
    plan_alias_import, plan_alias_upsert, rollback_alias_overlay,
};
pub use audit::{
    AuditDeps, AuditFacetsReport, AuditOverlayReport, EvidenceBreakdown, GovernanceAuditReport,
    GovernanceBlocker, GovernanceObservationsReport, audit_library,
};
pub use compile::{
    apply_overlay_to_records, compile_from_live_digests, compile_library_overlay,
    empty_alias_set_digest, namespace_bindings_for_roots, scope_tier_for_kind,
};
pub use health::count_winner_health;
