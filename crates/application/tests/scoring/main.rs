#[allow(dead_code)]
#[path = "../fixtures/mod.rs"]
mod fixtures;

mod cache;
mod endpoint;
mod phase;

use skill_issue_application::ports::{
    DebitSessionFence, ScoredCandidateItem, SystemOneEndpointConfig,
};
use skill_issue_application::scoring::{
    ApprovedJudgeState, BatchRequest, ScoringDeps, pack_approved_state,
    redact_and_build_candidates, scope_digest_for_bound,
};
use skill_issue_domain::session::SessionRef;

use fixtures::memory_store::{
    MemoryStore,
    routes::{FIRST, bound},
};
use fixtures::mock_scorer::{MemoryCache, MockScorer};
use fixtures::system_fakes::{FixedClock, StaticConfig};
use fixtures::{make_skill_record, root_session, started_store, test_endpoint};

struct BatchFixture {
    session: SessionRef,
    scope: String,
    store: MemoryStore,
    cache: MemoryCache,
    scorer: MockScorer,
    config: StaticConfig,
    clock: FixedClock,
    endpoint: SystemOneEndpointConfig,
    state: ApprovedJudgeState,
    candidates: Vec<ScoredCandidateItem>,
}

impl BatchFixture {
    fn new() -> Result<Self, String> {
        let records = vec![make_skill_record("sql-opt", "SQL tuning")];
        let session = root_session("push")?;
        let store = started_store(records.clone(), &session)?;
        let config = StaticConfig::valid()?;
        let state = pack_approved_state(
            "cached q",
            None,
            &[],
            0,
            &config.privacy,
            config.global.state_max_chars,
        )
        .map_err(|error| format!("{error:?}"))?;
        let candidates = redact_and_build_candidates(&records, &config.privacy)
            .map_err(|error| error.to_string())?;
        let scorer = MockScorer::default();
        scorer.set_noul(vec![0], MockScorer::score_single(0, 8_900));
        store.permit(FIRST, bound(&session, "scoring"), 1, 1, 2_000);
        Ok(Self {
            scope: scope_digest_for_bound(&session),
            session,
            store,
            cache: MemoryCache::default(),
            scorer,
            config,
            clock: FixedClock::at(2_000),
            endpoint: test_endpoint()?,
            state,
            candidates,
        })
    }

    fn deps(&self) -> ScoringDeps<'_> {
        ScoringDeps {
            store: &self.store,
            cache: &self.cache,
            scorer: &self.scorer,
            config: &self.config,
            clock: &self.clock,
        }
    }

    fn request(&self) -> BatchRequest<'_> {
        BatchRequest {
            endpoint: &self.endpoint,
            privacy: &self.config.privacy,
            invocation: &self.config.global.invocation,
            breaker_params: self.config.global.breaker,
            scope: bound(&self.session, "scoring"),
            session_fence: DebitSessionFence::BoundSearch {
                session: self.session.clone(),
                turn_seq: None,
            },
            scope_digest: &self.scope,
            catalog_fingerprint: "rev:1",
            rendered_state: &self.state,
            candidates: &self.candidates,
            deadline_ms: 5_000,
            debounce_session: None,
        }
    }
}
