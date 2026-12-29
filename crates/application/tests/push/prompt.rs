use skill_issue_application::ports::ScorerWireOutcome;
use skill_issue_application::push::{PushDeps, PushOutcome, handle_user_prompt};
use skill_issue_application::scoring::key_builder::KeyBuildParams;
use skill_issue_application::scoring::{
    build_noul_key, build_scored_candidates, scope_digest_for_bound,
};
use skill_issue_domain::breaker::{BreakerMode, BreakerState, TripOrigin};
use skill_issue_domain::governor::{CacheBatch, CachedObservation, InvocationProfile, SkipReason};
use skill_issue_domain::retrieval::{ApprovedContext, JudgeContextInput, pack_judge_state};
use skill_issue_domain::session::SessionRef;

use crate::fixtures::memory_store::{MemoryCache, MemoryStore};
use crate::fixtures::mock_scorer::MockScorer;
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{make_skill_record, prompt_req, root_session, started_store};

struct PushHarness {
    sref: SessionRef,
    store: MemoryStore,
    cache: MemoryCache,
    scorer: MockScorer,
    cfg: StaticConfig,
    clock: FixedClock,
}

impl PushHarness {
    fn new(id: &str, now_ms: u64) -> Result<Self, String> {
        let sref = root_session(id)?;
        let store = started_store(vec![make_skill_record("sql-opt", "SQL tuning")], &sref)?;
        Ok(Self {
            sref,
            store,
            cache: MemoryCache::default(),
            scorer: MockScorer::default(),
            cfg: StaticConfig::valid()?,
            clock: FixedClock::at(now_ms),
        })
    }

    fn queue_noul(&self, score_bps: u16) {
        self.scorer
            .noul_queue
            .borrow_mut()
            .push_back(MockScorer::score_single(0, score_bps));
    }

    fn send(&self, id: &str, text: &str, ts: i64) -> PushOutcome {
        let deps = PushDeps {
            store: &self.store,
            cache: &self.cache,
            scorer: &self.scorer,
            config: &self.cfg,
            clock: &self.clock,
        };
        handle_user_prompt(&deps, &prompt_req(self.sref.clone(), id, text, ts))
    }
}

#[test]
fn pull_only_skips_with_zero_http() -> Result<(), String> {
    let mut h = PushHarness::new("s1", 1_000)?;
    h.cfg.global.invocation.profile = InvocationProfile::PullOnly;

    let out = h.send("p1", "Optimize SQL", 1_000);

    assert_eq!(out, PushOutcome::Skipped(SkipReason::ObservationOnly));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn stable_ack_skips_with_anchor_and_no_touch_delta() -> Result<(), String> {
    let h = PushHarness::new("s2", 1_000)?;
    h.queue_noul(7_500);
    let first = h.send("p1", "Tune query", 1_000);
    assert!(matches!(first, PushOutcome::Recommended(_)));
    h.clock.set(5_000);

    let second = h.send("p2", "ok", 5_000);

    assert_eq!(second, PushOutcome::Skipped(SkipReason::StableAck));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn question_sql_does_not_skip_as_stable_ack() -> Result<(), String> {
    let h = PushHarness::new("s3", 1_000)?;
    h.queue_noul(7_500);
    h.queue_noul(2_000);
    let first = h.send("p1", "Tune query", 1_000);
    assert!(matches!(first, PushOutcome::Recommended(_)));
    h.clock.set(5_000);

    let second = h.send("p2", "SQL?", 5_000);

    assert!(matches!(second, PushOutcome::Recommended(_)));
    assert_eq!(h.scorer.total_posts(), 2);
    Ok(())
}

#[test]
fn auth_origin_denial_blocks_before_cache_lookup() -> Result<(), String> {
    let h = PushHarness::new("s4", 2_000)?;
    let ep = h.cfg.endpoint.clone().map_err(|e| e.to_string())?;
    h.store.breakers.borrow_mut().insert(
        ep.canonical_identity(),
        BreakerState {
            mode: BreakerMode::Open,
            epoch: 1,
            consecutive_failures: 1,
            opened_at_ms: Some(1_000),
            open_until_ms: 61_000,
            retry_until_ms: 0,
            trip_origin: Some(TripOrigin::Auth),
        },
    );

    let out = h.send("p1", "Tune query", 2_000);

    assert!(matches!(out, PushOutcome::Degraded { reason: "auth", .. }));
    assert_eq!(*h.cache.get_calls.borrow(), 0);
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn exact_cache_hit_serves_with_zero_debit_and_zero_posts() -> Result<(), String> {
    let h = PushHarness::new("s5", 2_000)?;
    let recs = vec![make_skill_record("sql-opt", "SQL tuning")];
    let ep = h.cfg.endpoint.clone().map_err(|e| e.to_string())?;
    let state = pack_judge_state(&JudgeContextInput {
        approved: ApprovedContext {
            current_request: Some("unrelated text"),
            ..ApprovedContext::default()
        },
        state_max_chars: h.cfg.global.state_max_chars,
    })
    .map_err(|e| format!("{e:?}"))?;
    let key = build_noul_key(&KeyBuildParams {
        endpoint_key: &ep.canonical_identity(),
        model_pin: &ep.model_pin,
        policy_revision: h.cfg.privacy.policy_revision,
        scope_digest: &scope_digest_for_bound(&h.sref),
        catalog_fingerprint: "rev:1",
        mode: "noul",
        rendered_state: &state,
        candidates: &build_scored_candidates(&recs),
    });
    h.cache.entries.borrow_mut().push(CacheBatch {
        key,
        created_ms: 1_000,
        ttl_ms: 300_000,
        observations: vec![CachedObservation {
            handle: 0,
            score_bps: 8_200,
            group_id: 0,
            none_bps: None,
        }],
    });

    let out = h.send("p1", "unrelated text", 2_000);

    match out {
        PushOutcome::Recommended(rec) => {
            assert!(rec.from_cache);
            assert_eq!(rec.posts_sent, 0);
            assert_eq!(rec.required_ids, vec!["sql-opt"]);
        }
        other => return Err(format!("expected cached recommendation, got {other:?}")),
    }
    assert_eq!(h.store.ledger.borrow().permits.len(), 0);
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn http_429_persists_embargo_immediately_and_blocks_next_send() -> Result<(), String> {
    let h = PushHarness::new("s6", 10_000)?;
    h.scorer
        .noul_queue
        .borrow_mut()
        .push_back(ScorerWireOutcome::Http429 {
            retry_after_raw: Some("120".into()),
        });
    let ep = h.cfg.endpoint.clone().map_err(|e| e.to_string())?;

    let first = h.send("p1", "first query", 10_000);
    h.clock.set(15_000);
    let second = h.send("p2", "second query", 15_000);

    assert!(matches!(
        first,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    assert_eq!(second, PushOutcome::Skipped(SkipReason::RetryAfter));
    assert_eq!(
        h.store
            .breakers
            .borrow()
            .get(&ep.canonical_identity())
            .map(|b| b.retry_until_ms),
        Some(130_000)
    );
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn noul_unsupported_falls_back_to_choice_with_separate_permits() -> Result<(), String> {
    let h = PushHarness::new("s7", 1_000)?;
    h.scorer
        .noul_queue
        .borrow_mut()
        .push_back(ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "missing".into(),
        });
    h.scorer
        .choice_queue
        .borrow_mut()
        .push_back(MockScorer::choice_single(0, 8_000, 1_500));

    let out = h.send("p1", "optimize query", 1_000);

    match out {
        PushOutcome::Recommended(rec) => {
            assert_eq!(rec.mode, "choice");
            assert_eq!(rec.posts_sent, 2);
            assert_eq!(rec.required_ids, vec!["sql-opt"]);
        }
        other => return Err(format!("expected choice fallback, got {other:?}")),
    }
    assert_eq!(h.store.ledger.borrow().permits.len(), 2);
    Ok(())
}

#[test]
fn live_hook_timeout_fails_open_with_degraded_diagnostic() -> Result<(), String> {
    let h = PushHarness::new("s8", 1_000)?;
    h.scorer
        .noul_queue
        .borrow_mut()
        .push_back(ScorerWireOutcome::Timeout);

    let out = h.send("p1", "optimize query", 1_000);

    assert!(matches!(
        out,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    Ok(())
}
