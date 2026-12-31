use skill_issue_application::ApplicationError;
use skill_issue_application::ports::BindingSnapshot;
use skill_issue_application::pull::{SkillStatusRequest, StatusDeps, get_skill_status};
use skill_issue_domain::session::{BindingStatus, DeliveryChannel};

use crate::fixtures::memory_store::prompt::snapshot;
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{PROJECT_ROOT, make_skill_record, root_session, started_store};

#[test]
fn status_rejects_different_claimed_project() -> Result<(), String> {
    let session = root_session("status-project")?;
    let store = started_store(Vec::new(), &session)?;
    let mut cfg = StaticConfig::valid()?;
    cfg.endpoint = Err(ApplicationError::ScorerConfigInvalid(
        "config read first".into(),
    ));
    let clock = FixedClock::at(1_000);
    let deps = StatusDeps {
        store: &store,
        config: &cfg,
        clock: &clock,
    };
    let req = SkillStatusRequest {
        project_root: "/another-project".into(),
        session: Some(session),
    };

    let outcome = get_skill_status(&deps, &req);

    assert!(matches!(
        outcome,
        Err(ApplicationError::SessionBindingConflict(_))
    ));
    Ok(())
}

#[test]
fn status_reports_store_health_and_closed_breaker() -> Result<(), String> {
    // Arrange
    let sref = root_session("st-1")?;
    let record = make_skill_record("sql-opt", "SQL tuning");
    let store = started_store(vec![record.clone()], &sref)?;
    let mut session = snapshot(&sref);
    session.bindings.push(BindingSnapshot {
        key: record.key.clone(),
        status: BindingStatus::Delivered,
        delivered_via: Some(DeliveryChannel::Mcp),
        score: None,
        last_recommended_turn: None,
        reentry_armed: false,
    });
    store.snapshots.set(sref.clone(), Some(session));
    let cfg = StaticConfig::valid()?;
    let clock = FixedClock::at(1_000);
    let deps = StatusDeps {
        store: &store,
        config: &cfg,
        clock: &clock,
    };

    // Act
    let status = get_skill_status(
        &deps,
        &SkillStatusRequest {
            project_root: PROJECT_ROOT.into(),
            session: Some(sref),
        },
    )
    .map_err(|e| e.to_string())?;

    // Assert
    assert_eq!(
        status.bindings,
        [skill_issue_application::pull::BindingStatusEntry {
            scope_root_id: record.key.scope_root_id,
            skill_id: record.key.skill_id,
            state: "delivered",
            delivered_via: Some(DeliveryChannel::Mcp),
        }]
    );
    assert!(status.store_healthy);
    assert_eq!(status.indexed_skills, 1);
    assert_eq!(status.breaker_state, "closed");
    Ok(())
}

#[test]
fn catalog_listing_preserves_visible_records() -> Result<(), String> {
    // Arrange
    let sref = root_session("catalog-list")?;
    let record = make_skill_record("sql-opt", "SQL tuning");
    let store = started_store(vec![record.clone()], &sref)?;

    // Act
    let records = skill_issue_application::pull::list_skills(&store, PROJECT_ROOT);

    // Assert
    assert_eq!(records, Ok(vec![record]));
    Ok(())
}

#[test]
fn status_rejects_stale_session_generation() -> Result<(), String> {
    let sref = root_session("st-stale")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let mut stale = sref;
    stale.generation = 77;
    store.snapshots.set(stale.clone(), None);
    let cfg = StaticConfig::valid()?;
    let clock = FixedClock::at(1_000);
    let deps = StatusDeps {
        store: &store,
        config: &cfg,
        clock: &clock,
    };

    let res = get_skill_status(
        &deps,
        &SkillStatusRequest {
            project_root: PROJECT_ROOT.into(),
            session: Some(stale),
        },
    );

    assert!(matches!(
        res,
        Err(ApplicationError::SessionBindingConflict(_))
    ));
    Ok(())
}
