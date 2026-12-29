use std::cell::RefCell;

use skill_issue_application::ports::NoulChunkRequest;
use skill_issue_application::pull::{SearchDeps, SearchRequest, search_skills};
use skill_issue_domain::governor::PostLimit;

use super::*;
use crate::fixtures::mock_scorer::{MemoryCache, NoulCallback};
use crate::fixtures::{MODEL_PIN, make_skill_record, nonzero};

fn search_request(operation_id: &str) -> SearchRequest {
    SearchRequest {
        query: "SQL tuning".into(),
        limit: 1,
        include_delivered: false,
        offline: false,
        session: None,
        project_root: PROJECT_ROOT.into(),
        operation_id: operation_id.into(),
        turn_seq: None,
    }
}

#[test]
fn in_progress_search_debit_refuses_doctor_at_shared_minute_cap() -> Result<(), String> {
    let mut h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 8_000))?;
    h.cfg.global.invocation.max_posts_per_minute = PostLimit::AtMost(nonzero(1));
    h.store
        .skills
        .borrow_mut()
        .push(make_skill_record("sql-opt", "SQL tuning"));
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 8_000));
    let nested = RefCell::new(None);
    let before_reply = |_: &NoulChunkRequest| {
        *nested.borrow_mut() = Some(
            h.run("doctor", false, None)
                .map(|report| report.probe_status),
        );
    };
    let scorer = NoulCallback {
        scorer: &h.scorer,
        before_reply: &before_reply,
    };
    let cache = MemoryCache::default();
    let deps = SearchDeps {
        store: &h.store,
        cache: &cache,
        scorer: &scorer,
        config: &h.cfg,
        clock: &h.clock,
    };

    let search = search_skills(&deps, &search_request("search"));

    assert!(search.is_ok());
    assert!(matches!(
        *nested.borrow(),
        Some(Ok(ProbeStatus::Degraded {
            reason: "invocation_budget",
            ..
        }))
    ));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn endpoint_switch_refreshes_minute_room_and_preserves_doctor_operation_cap() -> Result<(), String>
{
    let mut h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 8_000))?;
    h.cfg.global.invocation.max_posts_per_minute = PostLimit::AtMost(nonzero(1));
    let first = h
        .run("original", false, None)
        .map_err(|error| error.to_string())?;
    h.cfg.endpoint =
        SystemOneEndpointConfig::validate_new("https://second.example", MODEL_PIN, None);

    let repeated = h
        .run("original", false, None)
        .map_err(|error| error.to_string())?;
    let fresh = h
        .run("fresh", false, None)
        .map_err(|error| error.to_string())?;

    assert_eq!(
        [first.posts_sent, repeated.posts_sent, fresh.posts_sent],
        [1, 0, 1]
    );
    assert!(matches!(
        repeated.probe_status,
        ProbeStatus::Degraded {
            reason: "invocation_budget",
            ..
        }
    ));
    Ok(())
}

#[test]
fn doctor_half_open_request_carries_lease_and_consumed_permit() -> Result<(), String> {
    let mut h = DoctorHarness::new(ProbeMode::Noul, MockScorer::score_single(0, 8_000))?;
    h.cfg.global.breaker.probe_lease_ms = 75;
    let endpoint = h.cfg.endpoint.clone().map_err(|error| error.to_string())?;
    h.store.breakers.borrow_mut().insert(
        endpoint.canonical_identity().into(),
        BreakerState {
            mode: BreakerMode::Open,
            open_until_ms: 900,
            trip_origin: Some(TripOrigin::Transport),
            ..BreakerState::closed()
        },
    );

    let report = h
        .run("lease", false, None)
        .map_err(|error| error.to_string())?;

    let calls = h.scorer.probe_calls.borrow();
    assert_eq!(report.posts_sent, 1);
    assert_eq!(calls[0].deadline_ms, 1_075);
    assert_eq!(calls[0].fence.lease_until_ms, Some(1_075));
    assert_eq!(
        h.store.finalized.borrow()[0].permit.as_ref(),
        Some(&calls[0].permit)
    );
    Ok(())
}
