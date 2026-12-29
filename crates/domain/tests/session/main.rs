mod delivery;
mod lifecycle;
mod scoring;

use skill_issue_domain::DomainError;
use skill_issue_domain::session::{
    ActiveCatalog, CatalogEntry, EventReceipt, HarnessNamespace, ScopeKey, SessionRef,
    SessionRegistry, SkillKey, TransitionOutcome,
};

fn setup_started_registry() -> Result<(SessionRegistry, SessionRef, SkillKey), DomainError> {
    let key = SkillKey::new("global", "rust", "v1");
    let mut catalog = ActiveCatalog {
        revision: 1,
        ..ActiveCatalog::default()
    };
    catalog.entries.insert(
        key.slot_id(),
        CatalogEntry::global(key.clone(), "sha256:ok", 120, true),
    );
    let mut reg = SessionRegistry::new(catalog);
    let target = SessionRef::try_root(
        HarnessNamespace::Codex,
        ScopeKey::new("/repo", "wt-main"),
        "s1",
    )?;
    let outcome = reg.start_session(
        target.clone(),
        EventReceipt::Start {
            source_id: "st".to_string(),
        },
        1_000,
        1_000,
    )?;
    require_applied(outcome, "fixture session start")?;
    Ok((reg, target, key))
}

fn require_applied(outcome: TransitionOutcome, operation: &'static str) -> Result<(), DomainError> {
    (outcome == TransitionOutcome::Applied)
        .then_some(())
        .ok_or(DomainError::EmptyField(operation))
}

fn compact(registry: &mut SessionRegistry, target: &SessionRef) -> Result<SessionRef, DomainError> {
    let outcome = registry.compact_generation(
        target,
        1,
        EventReceipt::Invalidate {
            generation: 1,
            source_id: "compact".into(),
        },
        1_800,
        1_800,
    )?;
    require_applied(outcome, "fixture compaction")?;
    Ok(target.with_generation(2))
}
