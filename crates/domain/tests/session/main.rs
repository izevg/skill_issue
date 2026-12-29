mod delivery;
mod lifecycle;
mod scoring;

use skill_issue_domain::DomainError;
use skill_issue_domain::session::{EventReceipt, SessionRef, SessionRegistry, TransitionOutcome};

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
