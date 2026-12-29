use skill_issue_application::pull::{SkillStatusRequest, StatusDeps, get_skill_status};

use crate::fixtures::system_fakes::StaticConfig;
use crate::fixtures::{PROJECT_ROOT, make_skill_record, root_session, started_store};

#[test]
fn status_reports_store_health_and_closed_breaker() -> Result<(), String> {
    let sref = root_session("st-1")?;
    let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
    let cfg = StaticConfig::valid()?;
    let deps = StatusDeps {
        store: &store,
        config: &cfg,
    };

    let status = get_skill_status(
        &deps,
        &SkillStatusRequest {
            project_root: PROJECT_ROOT.into(),
            session: Some(sref),
        },
    )
    .map_err(|e| e.to_string())?;

    assert!(status.store_healthy);
    assert_eq!(status.indexed_skills, 1);
    assert_eq!(status.breaker_state, "closed");
    Ok(())
}
