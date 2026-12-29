use super::*;
use skill_issue_application::ports::ScoredCandidateItem;
use skill_issue_application::scoring::{
    ApprovedJudgeState, BatchRequest, BatchRunError, ScoringDeps, run_scored_batch,
};
use skill_issue_domain::governor::OperationScope;

const SYNTHETIC_SECRET: &str = "fixture-credential-needle";

struct PrivacyFixture {
    cfg: StaticConfig,
    cache: MemoryCache,
    store: MemoryStore,
    scorer: MockScorer,
}

impl PrivacyFixture {
    fn new() -> Result<Self, String> {
        Ok(Self {
            cfg: StaticConfig::valid()?,
            cache: MemoryCache::default(),
            store: MemoryStore::healthy_empty(),
            scorer: MockScorer::default(),
        })
    }

    fn run(
        &self,
        state: &ApprovedJudgeState,
        item: ScoredCandidateItem,
    ) -> Result<(), BatchRunError> {
        let endpoint = self
            .cfg
            .endpoint
            .as_ref()
            .map_err(|error| BatchRunError::StoreError(error.clone()))?;
        let clock = FixedClock::at(1_000);
        run_scored_batch(
            &ScoringDeps {
                store: &self.store,
                cache: &self.cache,
                scorer: &self.scorer,
                config: &self.cfg,
                clock: &clock,
            },
            &BatchRequest {
                endpoint,
                privacy: &self.cfg.privacy,
                invocation: &self.cfg.global.invocation,
                breaker_params: self.cfg.global.breaker,
                scope: OperationScope::UnboundSearch {
                    operation_id: "privacy".into(),
                },
                scope_digest: "privacy",
                catalog_fingerprint: "rev:1",
                rendered_state: state,
                candidates: &[item],
                deadline_ms: 10_000,
                debounce_session: None,
            },
        )
        .map(|_| ())
    }

    fn assert_denied(&self, result: Result<(), BatchRunError>) {
        assert_eq!(
            result,
            Err(BatchRunError::Skipped(SkipReason::PreflightDenied))
        );
        assert_eq!(*self.cache.get_calls.borrow(), 0);
        assert_eq!(self.scorer.total_posts(), 0);
    }
}

fn state(query: &str, policy: &EndpointPrivacyPolicy) -> Result<ApprovedJudgeState, String> {
    pack_approved_state(query, Some("Workspace instructions"), &[], 0, policy, 1_000)
        .map_err(|error| format!("{error:?}"))
}

fn candidate() -> ScoredCandidateItem {
    ScoredCandidateItem {
        handle: 0,
        scope_root_id: "root".into(),
        skill_id: "sql".into(),
        name: "SQL".into(),
        description: "Query planner".into(),
        fingerprint: "sql:1".into(),
    }
}

#[test]
fn matching_policy_can_still_deny_the_current_request() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    f.cfg.privacy.allow_current_request = false;
    f.cfg.privacy.allow_project_instructions = true;
    let rendered = state("SQL query", &f.cfg.privacy)?;

    let result = f.run(&rendered, candidate());

    f.assert_denied(result);
    Ok(())
}

#[test]
fn matching_policy_can_still_deny_catalog_metadata() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    f.cfg.privacy.allow_catalog_metadata = false;
    let rendered = state("SQL query", &f.cfg.privacy)?;

    let result = f.run(&rendered, candidate());

    f.assert_denied(result);
    Ok(())
}

#[test]
fn candidate_metadata_requires_both_name_and_description() -> Result<(), String> {
    let privacy = EndpointPrivacyPolicy::default();
    let records = [
        IndexedSkillRecord {
            name: String::new(),
            ..make_skill_record("missing-name", "Query planner")
        },
        make_skill_record("missing-description", ""),
        make_skill_record("complete", "Query planner"),
    ];

    let candidates = redact_and_build_candidates(&records, &privacy).map_err(|e| e.to_string())?;

    let skill_ids: Vec<_> = candidates
        .iter()
        .map(|item| item.skill_id.as_str())
        .collect();
    assert_eq!(skill_ids, ["complete"]);
    Ok(())
}

#[test]
fn judge_state_approved_by_a_stale_policy_is_denied() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    let rendered = state("SQL query", &f.cfg.privacy)?;
    f.cfg.privacy.policy_revision += 1;

    let result = f.run(&rendered, candidate());

    f.assert_denied(result);
    Ok(())
}

#[test]
fn private_key_marker_in_candidate_name_is_denied() -> Result<(), String> {
    let f = PrivacyFixture::new()?;
    let rendered = state("SQL query", &f.cfg.privacy)?;
    let item = ScoredCandidateItem {
        name: "PRIVATE KEY".into(),
        ..candidate()
    };

    let result = f.run(&rendered, item);

    f.assert_denied(result);
    Ok(())
}

#[test]
fn configured_secret_in_candidate_description_is_denied() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    f.cfg.privacy.extra_secrets.push(SYNTHETIC_SECRET.into());
    let rendered = state("SQL query", &f.cfg.privacy)?;
    let item = ScoredCandidateItem {
        description: SYNTHETIC_SECRET.into(),
        ..candidate()
    };

    let result = f.run(&rendered, item);

    f.assert_denied(result);
    Ok(())
}

#[test]
fn endpoint_credential_in_rendered_state_is_denied() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    f.cfg.endpoint = SystemOneEndpointConfig::validate_new(
        "https://scorer.example",
        "model-v1",
        Some(SYNTHETIC_SECRET),
    );
    let rendered = state(SYNTHETIC_SECRET, &f.cfg.privacy)?;

    let result = f.run(&rendered, candidate());

    f.assert_denied(result);
    Ok(())
}

#[test]
fn configured_secret_in_model_pin_is_denied() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    f.cfg.privacy.extra_secrets.push(SYNTHETIC_SECRET.into());
    f.cfg.endpoint =
        SystemOneEndpointConfig::validate_new("https://scorer.example", SYNTHETIC_SECRET, None);
    let rendered = state("SQL query", &f.cfg.privacy)?;

    let result = f.run(&rendered, candidate());

    f.assert_denied(result);
    Ok(())
}
