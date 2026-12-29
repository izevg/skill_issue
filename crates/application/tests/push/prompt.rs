use skill_issue_application::ports::{
    EndpointPrivacyPolicy, IndexedSkillRecord, LexicalCandidateHit, ScorerWireOutcome,
    SystemOneEndpointConfig,
};
use skill_issue_application::push::{PushDeps, PushOutcome, handle_user_prompt};
use skill_issue_application::scoring::key_builder::KeyBuildParams;
use skill_issue_application::scoring::{
    build_mode_key, pack_approved_state, redact_and_build_candidates, scope_digest_for_bound,
};
use skill_issue_domain::breaker::{BreakerMode, BreakerState, TripOrigin};
use skill_issue_domain::governor::{
    CacheBatch, CachedObservation, InvocationProfile, SkipReason, TouchSet,
};
use skill_issue_domain::retrieval::LexicalEvidence;
use skill_issue_domain::session::SessionRef;

use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::mock_scorer::{MemoryCache, MockScorer};
use crate::fixtures::system_fakes::{FixedClock, StaticConfig};
use crate::fixtures::{
    make_many_records, make_skill_record, prompt_req, root_session, started_store,
};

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
        Self::with_records(id, now_ms, vec![make_skill_record("sql-opt", "SQL tuning")])
    }

    fn with_records(
        id: &str,
        now_ms: u64,
        records: Vec<IndexedSkillRecord>,
    ) -> Result<Self, String> {
        let sref = root_session(id)?;
        let store = started_store(records, &sref)?;
        Ok(Self {
            sref,
            store,
            cache: MemoryCache::default(),
            scorer: MockScorer::default(),
            cfg: StaticConfig::valid()?,
            clock: FixedClock::at(now_ms),
        })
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

    fn send_reask(&self, id: &str, text: &str, ts: i64) -> PushOutcome {
        let mut req = prompt_req(self.sref.clone(), id, text, ts);
        req.explicit_reask = true;
        let deps = PushDeps {
            store: &self.store,
            cache: &self.cache,
            scorer: &self.scorer,
            config: &self.cfg,
            clock: &self.clock,
        };
        handle_user_prompt(&deps, &req)
    }

    fn endpoint(&self) -> Result<SystemOneEndpointConfig, String> {
        self.cfg.endpoint.clone().map_err(|e| e.to_string())
    }

    fn seed_lexical_hits(&self, count: usize) {
        let hits: Vec<_> = (0..count)
            .map(|i| LexicalCandidateHit {
                record: make_skill_record(
                    &format!("skill-{i:03}"),
                    &format!("Skill {i} description"),
                ),
                evidence: LexicalEvidence {
                    bm25: -1.0,
                    ..LexicalEvidence::default()
                },
            })
            .collect();
        *self.store.lexical_hits.borrow_mut() = hits;
    }

    fn seed_scored_first_turn(&self) -> PushOutcome {
        self.scorer
            .set_noul(vec![0], MockScorer::score_single(0, 7_500));
        self.send("p1", "Tune query", 1_000)
    }

    fn follow_up_is_recommended(
        &self,
        id: &str,
        text: &str,
        ts: i64,
        reask: bool,
    ) -> (PushOutcome, PushOutcome) {
        let first = self.seed_scored_first_turn();
        self.clock.set(u64::try_from(ts).unwrap_or(0));
        let second = if reask {
            self.send_reask(id, text, ts)
        } else {
            self.send(id, text, ts)
        };
        (first, second)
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
fn unscored_failed_first_turn_cannot_establish_stable_anchor() -> Result<(), String> {
    let h = PushHarness::new("s-anchor", 1_000)?;
    h.scorer
        .set_noul(vec![0], ScorerWireOutcome::ParseError("bad json".into()));
    let first = h.send("p1", "Tune query", 1_000);
    h.clock.set(5_000);
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 7_500));

    let second = h.send("p2", "ok", 5_000);

    assert!(matches!(first, PushOutcome::Degraded { .. }));
    assert!(matches!(second, PushOutcome::Recommended(_)));
    assert_eq!(h.scorer.total_posts(), 2);
    Ok(())
}

#[test]
fn stable_ack_skips_after_complete_anchor_and_ignores_covered_reread() -> Result<(), String> {
    let h = PushHarness::new("s2", 1_000)?;
    let first = h.seed_scored_first_turn();
    h.store
        .covered_bits
        .borrow_mut()
        .insert(h.sref.key.clone(), 0b100);
    h.store.registry.borrow_mut().record_touch(
        &h.sref,
        TouchSet {
            strong: 0b100,
            weak: 0,
        },
        2_000,
    );
    h.clock.set(5_000);

    let second = h.send("p2", "ok", 5_000);

    assert!(matches!(first, PushOutcome::Recommended(_)));
    assert_eq!(second, PushOutcome::Skipped(SkipReason::StableAck));
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

fn assert_both_recommended(pair: (PushOutcome, PushOutcome), posts: usize) {
    assert!(matches!(pair.0, PushOutcome::Recommended(_)));
    assert!(matches!(pair.1, PushOutcome::Recommended(_)));
    assert_eq!(posts, 2);
}

#[test]
fn explicit_reask_overrides_stable_ack() -> Result<(), String> {
    let h = PushHarness::new("s-reask", 1_000)?;
    let pair = h.follow_up_is_recommended("p2", "ok", 5_000, true);
    assert_both_recommended(pair, h.scorer.total_posts());
    Ok(())
}

#[test]
fn distinct_prompts_with_same_candidates_do_not_debounce() -> Result<(), String> {
    let h = PushHarness::new("s-deb", 1_000)?;
    let pair = h.follow_up_is_recommended("p2", "completely different query", 1_200, false);
    assert_both_recommended(pair, h.scorer.total_posts());
    Ok(())
}

#[test]
fn denied_privacy_preflight_skips_with_zero_cache_reads() -> Result<(), String> {
    let mut h = PushHarness::new("s-priv", 1_000)?;
    h.cfg.privacy = EndpointPrivacyPolicy {
        allow_catalog_metadata: false,
        ..EndpointPrivacyPolicy::default()
    };

    let out = h.send("p1", "Tune query", 1_000);

    assert_eq!(out, PushOutcome::Skipped(SkipReason::PreflightDenied));
    assert_eq!(*h.cache.get_calls.borrow(), 0);
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn auth_origin_denial_blocks_before_cache_lookup() -> Result<(), String> {
    let h = PushHarness::new("s4", 2_000)?;
    let ep = h.endpoint()?;
    h.store.breakers.borrow_mut().insert(
        ep.canonical_identity().to_string(),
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
    let ep = h.endpoint()?;
    let recs = vec![make_skill_record("sql-opt", "SQL tuning")];
    let cands = redact_and_build_candidates(&recs, &h.cfg.privacy).map_err(|e| e.to_string())?;
    let state = pack_approved_state(
        "cached q",
        None,
        &[],
        0,
        &h.cfg.privacy,
        h.cfg.global.state_max_chars,
    )
    .map_err(|e| format!("{e:?}"))?;
    let key = build_mode_key(&KeyBuildParams {
        endpoint_key: ep.canonical_identity(),
        model_pin: ep.model_pin(),
        policy_revision: h.cfg.privacy.policy_revision,
        scope_digest: &scope_digest_for_bound(&h.sref),
        catalog_fingerprint: "rev:1",
        mode: "noul",
        rendered_state: &state,
        candidates: &cands,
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

    let out = h.send("p1", "cached q", 2_000);

    assert!(matches!(
        out,
        PushOutcome::Recommended(ref rec) if rec.from_cache && rec.posts_sent == 0 && rec.required_ids == vec!["sql-opt"]
    ));
    assert_eq!(h.store.permit_count_for(ep.canonical_identity()), 0);
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

fn set_noul_outcome(h: &PushHarness, handles: Vec<u32>, outcome: ScorerWireOutcome) {
    h.scorer.set_noul(handles, outcome);
}

#[test]
fn multichunk_429_stops_before_second_chunk() -> Result<(), String> {
    let mut h = PushHarness::with_records("s6-mc", 10_000, make_many_records(65))?;
    h.cfg.global.shortlist_max = 128;
    h.seed_lexical_hits(65);
    set_noul_outcome(
        &h,
        (0..64).collect(),
        ScorerWireOutcome::Http429 {
            retry_after_raw: Some("120".into()),
        },
    );
    set_noul_outcome(&h, vec![64], MockScorer::score_single(64, 9_000));
    let ep = h.endpoint()?;

    let out = h.send("p1", "skill description", 10_000);

    assert!(matches!(
        out,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    assert_eq!(h.scorer.total_posts(), 1);
    assert_eq!(h.store.permit_count_for(ep.canonical_identity()), 1);
    assert_eq!(
        h.store
            .breakers
            .borrow()
            .get(ep.canonical_identity())
            .map(|b| b.retry_until_ms),
        Some(130_000)
    );
    Ok(())
}

#[test]
fn timeout_finalizes_breaker_to_open() -> Result<(), String> {
    let h = PushHarness::new("s-to", 1_000)?;
    let ep = h.endpoint()?;
    set_noul_outcome(&h, vec![0], ScorerWireOutcome::Timeout);

    let out = h.send("p1", "optimize query", 1_000);

    assert!(matches!(
        out,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    assert_eq!(
        h.store
            .breakers
            .borrow()
            .get(ep.canonical_identity())
            .map(|b| b.mode.clone()),
        Some(BreakerMode::Open)
    );
    Ok(())
}

#[test]
fn noul_unsupported_falls_back_to_choice_with_separate_permits() -> Result<(), String> {
    let h = PushHarness::new("s7", 1_000)?;
    let ep = h.endpoint()?;
    h.scorer.set_noul(
        vec![0],
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "missing".into(),
        },
    );
    h.scorer
        .set_choice(0, vec![0], MockScorer::choice_single(0, 8_000, 1_500));

    let out = h.send("p1", "optimize query", 1_000);

    assert!(matches!(
        out,
        PushOutcome::Recommended(ref rec) if rec.mode == "choice" && rec.posts_sent == 2 && rec.required_ids == vec!["sql-opt"]
    ));
    assert_eq!(h.store.permit_count_for(ep.canonical_identity()), 2);
    Ok(())
}

#[test]
fn inflight_owner_skips_without_overwriting_active_turn() -> Result<(), String> {
    let h = PushHarness::new("s-inf", 1_000)?;
    h.store.inflight_owners.borrow_mut().insert(
        (h.sref.key.clone(), h.sref.generation, "p1".into()),
        "other-owner".into(),
    );

    let out = h.send("p1", "optimize query", 1_000);

    assert_eq!(out, PushOutcome::Skipped(SkipReason::InFlight));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn partial_batch_preserves_focus_and_does_not_set_anchor() -> Result<(), String> {
    let h = PushHarness::with_records("s-part", 1_000, make_many_records(31))?;
    h.scorer.set_noul(
        (0..31).collect(),
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "no noul".into(),
        },
    );
    h.scorer.set_choice(
        0,
        (0..15).collect(),
        MockScorer::choice_single(0, 8_000, 1_000),
    );
    h.scorer.set_choice(
        1,
        (15..30).collect(),
        MockScorer::choice_single(15, 7_600, 1_000),
    );
    h.scorer.set_choice(
        2,
        vec![30],
        ScorerWireOutcome::ParseError("bad chunk".into()),
    );

    let out = h.send("p1", "skill description", 1_000);

    assert!(matches!(
        out,
        PushOutcome::Recommended(ref rec) if rec.partial_batch && rec.mode == "choice"
    ));
    assert!(h.store.anchors.borrow().get(&h.sref.key).is_none());
    Ok(())
}

#[test]
fn concurrent_touch_during_scoring_is_preserved_at_commit() -> Result<(), String> {
    let h = PushHarness::new("s-conc", 1_000)?;
    *h.store.on_reserve_hook.borrow_mut() = Some(TouchSet {
        strong: 0b1000,
        weak: 0,
    });

    let (first, second) = h.follow_up_is_recommended("p2", "ok", 5_000, false);

    assert!(matches!(first, PushOutcome::Recommended(_)));
    assert!(matches!(second, PushOutcome::Recommended(_)));
    assert_eq!(h.scorer.total_posts(), 2);
    Ok(())
}
