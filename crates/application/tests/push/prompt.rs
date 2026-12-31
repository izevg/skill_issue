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

use crate::fixtures::memory_store::{
    MemoryStore,
    prompt::snapshot,
    routes::{FIRST, RetrievalMode, prompt},
};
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
    fn new(now_ms: u64) -> Result<Self, String> {
        Self::with_records(now_ms, vec![make_skill_record("sql-opt", "SQL tuning")])
    }

    fn with_records(now_ms: u64, records: Vec<IndexedSkillRecord>) -> Result<Self, String> {
        let sref = root_session("push")?;
        let store = started_store(records, &sref)?;
        store.allow_turn(&sref, "p1", 1, now_ms);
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
                record: (&make_skill_record(
                    &format!("skill-{i:03}"),
                    &format!("Skill {i} description"),
                ))
                    .into(),
                evidence: LexicalEvidence {
                    bm25: -1.0,
                    ..LexicalEvidence::default()
                },
            })
            .collect();
        self.store.lexical_hits(1, RetrievalMode::Semantic, hits);
    }

    fn anchored_snapshot(&self, words: &[&str]) -> skill_issue_application::ports::SessionSnapshot {
        use skill_issue_application::ports::{ScorerCachePort, SemanticAnchor, SemanticControls};
        let scope = self.sref.canonical_bound_scope_key();
        let mut previous = snapshot(&self.sref);
        previous.last_applied_turn_seq = 1;
        previous.anchor = Some(SemanticAnchor {
            generation: 1,
            catalog_revision: 1,
            policy_revision: self.cfg.privacy.policy_revision,
            endpoint_key: FIRST.into(),
            controls: SemanticControls::from(&self.cfg.global),
            topic_hashes: words
                .iter()
                .map(|word| self.cache.hash_topic_token(&scope, word))
                .collect(),
            unresolved_substantive: false,
        });
        previous
    }

    fn sql_result(&self) {
        self.store.turn_result(
            &self.sref,
            "p1",
            1,
            vec![make_skill_record("sql-opt", "SQL tuning").key],
            "Relevant skills:\n- Required: sql-opt — SQL tuning\nLoad with load_skill(skill_id).\n",
        );
    }
}

#[test]
fn pull_only_skips_with_zero_http() -> Result<(), String> {
    let mut h = PushHarness::new(1_000)?;
    h.cfg.global.invocation.profile = InvocationProfile::PullOnly;

    let out = h.send("p1", "Optimize SQL", 1_000);

    assert_eq!(out, PushOutcome::Skipped(SkipReason::ObservationOnly));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn failed_first_turn_invalidates_without_establishing_an_anchor() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(1_000)?;
    h.scorer
        .set_noul(vec![0], ScorerWireOutcome::ParseError("bad json".into()));
    // Act
    let first = h.send("p1", "Tune query", 1_000);
    // Assert
    let skipped = h.store.skipped_commits.borrow();
    assert!(matches!(
        first,
        PushOutcome::Degraded {
            reason: "bad_response",
            ..
        }
    ));
    assert!(h.store.scored_commits.borrow().is_empty());
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0].invalidate_anchor);
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn stable_ack_skips_after_complete_anchor_and_ignores_covered_reread() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(5_000)?;
    let mut previous = h.anchored_snapshot(&["tune", "query"]);
    previous.focus = turns::focus(&h, 0b100, 2_000);
    previous.has_material_delta = false;
    h.store.allow_turn(&h.sref, "p2", 2, 5_000);
    h.store.reserve("p2", 2, previous);
    // Act
    let second = h.send("p2", "ok", 5_000);
    // Assert
    assert_eq!(second, PushOutcome::Skipped(SkipReason::StableAck));
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

#[test]
fn explicit_reask_overrides_stable_ack() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(5_000)?;
    h.store.allow_turn(&h.sref, "p2", 2, 5_000);
    h.store
        .reserve("p2", 2, h.anchored_snapshot(&["tune", "query"]));
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 7_500));
    // Act
    let second = h.send_reask("p2", "ok", 5_000);
    // Assert
    assert!(matches!(second, PushOutcome::Recommended(_)));
    assert!(h.store.scored_commits.borrow()[0].explicit_reask);
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn distinct_prompts_with_same_candidates_do_not_debounce() -> Result<(), String> {
    // Arrange
    let h = PushHarness::new(1_200)?;
    h.store.allow_turn(&h.sref, "p2", 2, 1_200);
    h.store.debounce.set(
        h.sref.clone(),
        Ok(Some(skill_issue_application::ports::DebounceMark {
            generation: 1,
            admitted_ms: 1_000,
            batch_digest: "v2:32353a64553f090e59b3710e18f016adf705c1b351aee1dc42dee279c86294bb"
                .into(),
        })),
    );
    h.scorer
        .set_noul(vec![0], MockScorer::score_single(0, 7_500));
    // Act
    let second = h.send("p2", "completely different query", 1_200);
    // Assert
    assert!(matches!(second, PushOutcome::Recommended(_)));
    assert_eq!(*h.store.debounce_calls.borrow(), [h.sref]);
    assert_eq!(h.scorer.total_posts(), 1);
    Ok(())
}

#[test]
fn denied_privacy_preflight_skips_with_zero_cache_reads() -> Result<(), String> {
    let mut h = PushHarness::new(1_000)?;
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
    let h = PushHarness::new(2_000)?;
    let ep = h.endpoint()?;
    h.store.breakers.set(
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
    let h = PushHarness::new(2_000)?;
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
    let batch = CacheBatch {
        key,
        created_ms: 1_000,
        ttl_ms: 300_000,
        observations: vec![CachedObservation {
            handle: 0,
            score_bps: 8_200,
            group_id: 0,
            none_bps: None,
        }],
    };
    h.cache.entries.borrow_mut().push(batch);

    h.sql_result();

    let out = h.send("p1", "cached q", 2_000);

    assert!(matches!(
        out,
        PushOutcome::Recommended(ref rec) if rec.from_cache && rec.posts_sent == 0 && rec.required_ids == vec!["sql-opt"]
    ));
    assert!(h.store.debounce_calls.borrow().is_empty());
    assert_eq!(h.store.permit_count_for(ep.canonical_identity()), 0);
    assert_eq!(h.scorer.total_posts(), 0);
    Ok(())
}

fn set_noul_outcome(h: &PushHarness, handles: Vec<u32>, outcome: ScorerWireOutcome) {
    h.scorer.set_noul(handles, outcome);
}

#[test]
fn multichunk_429_stops_before_second_chunk() -> Result<(), String> {
    use skill_issue_domain::breaker::CompletionOutcome;

    let mut h = PushHarness::with_records(10_000, make_many_records(65))?;
    h.store.permit(FIRST, prompt(&h.sref, 1), 2, 2, 10_000);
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

    let finalized = h.store.finalized.borrow();
    assert!(matches!(
        out,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    assert_eq!(h.scorer.total_posts(), 1);
    assert_eq!(h.store.permit_count_for(ep.canonical_identity()), 1);
    assert_eq!(finalized.len(), 1);
    assert_eq!(
        finalized[0].outcome,
        CompletionOutcome::Http429 {
            retry_after_ms: Some(120_000),
        }
    );
    Ok(())
}

#[test]
fn timeout_finalizes_breaker_to_open() -> Result<(), String> {
    use skill_issue_domain::breaker::CompletionOutcome;

    let h = PushHarness::new(1_000)?;
    set_noul_outcome(&h, vec![0], ScorerWireOutcome::Timeout);

    let out = h.send("p1", "optimize query", 1_000);

    let finalized = h.store.finalized.borrow();
    assert!(matches!(
        out,
        PushOutcome::Degraded {
            reason: "transport",
            ..
        }
    ));
    assert_eq!(finalized.len(), 1);
    assert_eq!(finalized[0].outcome, CompletionOutcome::Transport);
    Ok(())
}

#[test]
fn phase_error_tie_prefers_earlier_502_over_later_429() -> Result<(), String> {
    let h = PushHarness::with_records(1_000, make_many_records(31))?;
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
        ScorerWireOutcome::Http5xx {
            status: 502,
            detail: "bad gateway".into(),
        },
    );
    h.scorer.set_choice(
        1,
        (15..30).collect(),
        ScorerWireOutcome::Http429 {
            retry_after_raw: Some("30".into()),
        },
    );

    h.store.allow_turn(&h.sref, "p-tie", 1, 1_000);
    h.store.permit(FIRST, prompt(&h.sref, 1), 3, 2, 1_000);
    let out = h.send("p-tie", "skill description", 1_000);

    assert!(matches!(
        out,
        PushOutcome::Degraded { reason: "transport", ref detail } if detail.contains("502")
    ));
    Ok(())
}

#[test]
fn noul_unsupported_falls_back_to_choice_with_separate_permits() -> Result<(), String> {
    let h = PushHarness::new(1_000)?;
    let ep = h.endpoint()?;
    h.sql_result();
    h.scorer.set_noul(
        vec![0],
        ScorerWireOutcome::Unsupported {
            status: 404,
            detail: "missing".into(),
        },
    );
    h.scorer
        .set_choice(0, vec![0], MockScorer::choice_single(0, 8_500, 1_000));

    let out = h.send("p1", "optimize query", 1_000);

    assert!(matches!(
        out,
        PushOutcome::Recommended(ref rec) if rec.mode == "choice" && rec.posts_sent == 2 && rec.required_ids == vec!["sql-opt"]
    ));
    assert_eq!(h.store.permit_count_for(ep.canonical_identity()), 2);
    Ok(())
}

mod anchors;
mod authorization;
mod batch;
mod turns;
