use skill_issue_application::ports::{BindingSnapshot, LexicalCandidateHit, SessionSnapshot};
use skill_issue_domain::retrieval::LexicalEvidence;
use skill_issue_domain::session::{BindingStatus, DeliveryChannel};

use super::*;
use crate::fixtures::memory_store::{MemoryStore, prompt::snapshot, routes::RetrievalMode};

struct Fixture {
    session: SessionRef,
    store: MemoryStore,
    cache: MemoryCache,
    scorer: MockScorer,
    config: StaticConfig,
    clock: FixedClock,
}

fn binding(
    record: &skill_issue_application::ports::IndexedSkillRecord,
    status: BindingStatus,
    channel: Option<DeliveryChannel>,
) -> BindingSnapshot {
    BindingSnapshot {
        key: record.key.clone(),
        status,
        delivered_via: channel,
        score: None,
        last_recommended_turn: None,
        reentry_armed: false,
    }
}

impl Fixture {
    fn new() -> Result<Self, String> {
        let session = root_session("delivery-search")?;
        let sent = make_skill_record("delivered", "Guide");
        let pending = make_skill_record("recommended", "Guide");
        let newer = make_skill_record("updated", "Guide");
        let mut previous = newer.clone();
        previous.key.version_hash = "prior-version".into();
        let records = [sent.clone(), pending.clone(), newer.clone()];
        let store = started_store(records.to_vec(), &session)?;
        store.session_route(&session, 1, &records);
        store.snapshots.set(
            session.clone(),
            Some(SessionSnapshot {
                bindings: vec![
                    binding(&sent, BindingStatus::Delivered, Some(DeliveryChannel::Mcp)),
                    binding(&pending, BindingStatus::Recommended, None),
                    binding(
                        &previous,
                        BindingStatus::Delivered,
                        Some(DeliveryChannel::Cli),
                    ),
                ],
                ..snapshot(&session)
            }),
        );
        store.lexical_hits(
            1,
            RetrievalMode::Pull,
            records
                .iter()
                .map(|record| LexicalCandidateHit {
                    record: record.into(),
                    evidence: LexicalEvidence {
                        bm25: -4.0,
                        ..LexicalEvidence::default()
                    },
                })
                .collect(),
        );
        let scorer = MockScorer::default();
        scorer.set_noul(vec![0, 1], MockScorer::score_single(0, 8_900));
        scorer.set_noul(vec![0, 1, 2], MockScorer::score_single(0, 8_900));
        store.permit(FIRST, bound(&session, "delivery"), 1, 1, 2_000);
        Ok(Self {
            session,
            store,
            cache: MemoryCache::default(),
            scorer,
            config: StaticConfig::valid()?,
            clock: FixedClock::at(2_000),
        })
    }

    fn search(
        &self,
        offline: bool,
        include_delivered: bool,
    ) -> Result<skill_issue_application::pull::SearchResponse, ApplicationError> {
        search_skills(
            &SearchDeps {
                store: &self.store,
                cache: &self.cache,
                scorer: &self.scorer,
                config: &self.config,
                clock: &self.clock,
            },
            &SearchRequest {
                offline,
                include_delivered,
                ..base_req(Some(self.session.clone()), "guide", "delivery", 25)
            },
        )
    }
}

#[test]
fn semantic_search_excludes_delivered_but_retains_recommended_and_new_version() -> Result<(), String>
{
    // Arrange
    let fixture = Fixture::new()?;

    // Act
    let output = fixture
        .search(false, false)
        .map_err(|error| error.to_string())?;
    let calls = fixture.scorer.noul_calls.borrow();
    let candidates: Vec<_> = calls[0]
        .candidates
        .iter()
        .map(|entry| entry.skill_id.as_str())
        .collect();

    // Assert
    assert_eq!(candidates, ["recommended", "updated"]);
    assert_eq!(
        output.results[0].delivery_state.as_deref(),
        Some("recommended")
    );
    Ok(())
}

#[test]
fn semantic_search_can_include_delivered_binding() -> Result<(), String> {
    // Arrange
    let fixture = Fixture::new()?;

    // Act
    let output = fixture
        .search(false, true)
        .map_err(|error| error.to_string())?;
    let hit = &output.results[0];

    // Assert
    assert_eq!(
        (&*hit.skill_id, hit.delivery_state.as_deref()),
        ("delivered", Some("delivered"))
    );
    Ok(())
}

macro_rules! offline_delivery {
    ($name:ident, $include:literal, $expected:expr) => {
        #[test]
        fn $name() -> Result<(), String> {
            // Arrange
            let fixture = Fixture::new()?;

            // Act
            let output = fixture
                .search(true, $include)
                .map_err(|error| error.to_string())?;
            let hits: Vec<_> = output
                .results
                .iter()
                .map(|hit| (hit.skill_id.as_str(), hit.delivery_state.as_deref()))
                .collect();

            // Assert
            assert_eq!(hits, $expected);
            Ok(())
        }
    };
}

offline_delivery!(
    offline_excludes_delivered,
    false,
    [("recommended", Some("recommended")), ("updated", None)]
);
offline_delivery!(
    offline_can_include_delivered,
    true,
    [
        ("delivered", Some("delivered")),
        ("recommended", Some("recommended")),
        ("updated", None)
    ]
);
