use super::*;
use skill_issue_application::ports::{DebitSessionFence, ScoredCandidateItem};
use skill_issue_application::scoring::{
    ApprovedJudgeState, BatchRequest, BatchRunError, ScoringDeps, run_scored_batch,
    scope_digest_for_bound,
};
use skill_issue_domain::governor::OperationScope;
use skill_issue_domain::session::{HarnessNamespace, ScopeKey, SessionRef};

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
                session_fence: DebitSessionFence::Unbound,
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

fn eval_privacy(
    f: &PrivacyFixture,
    rendered: &ApprovedJudgeState,
    item: ScoredCandidateItem,
) -> (Result<(), BatchRunError>, usize, usize) {
    let result = f.run(rendered, item);
    (result, *f.cache.get_calls.borrow(), f.scorer.total_posts())
}

#[test]
fn matching_policy_can_still_deny_the_current_request() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    f.cfg.privacy.allow_current_request = false;
    f.cfg.privacy.allow_project_instructions = true;
    let rendered = state("SQL query", &f.cfg.privacy)?;

    let outcome = eval_privacy(&f, &rendered, candidate());

    assert_eq!(
        outcome,
        (
            Err(BatchRunError::Skipped(SkipReason::PreflightDenied)),
            0,
            0
        )
    );
    Ok(())
}

#[test]
fn matching_policy_can_still_deny_catalog_metadata() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    f.cfg.privacy.allow_catalog_metadata = false;
    let rendered = state("SQL query", &f.cfg.privacy)?;

    let outcome = eval_privacy(&f, &rendered, candidate());

    assert_eq!(
        outcome,
        (
            Err(BatchRunError::Skipped(SkipReason::PreflightDenied)),
            0,
            0
        )
    );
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

    let outcome = eval_privacy(&f, &rendered, candidate());

    assert_eq!(
        outcome,
        (
            Err(BatchRunError::Skipped(SkipReason::PreflightDenied)),
            0,
            0
        )
    );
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

    let outcome = eval_privacy(&f, &rendered, item);

    assert_eq!(
        outcome,
        (
            Err(BatchRunError::Skipped(SkipReason::PreflightDenied)),
            0,
            0
        )
    );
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

    let outcome = eval_privacy(&f, &rendered, item);

    assert_eq!(
        outcome,
        (
            Err(BatchRunError::Skipped(SkipReason::PreflightDenied)),
            0,
            0
        )
    );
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

    let outcome = eval_privacy(&f, &rendered, candidate());

    assert_eq!(
        outcome,
        (
            Err(BatchRunError::Skipped(SkipReason::PreflightDenied)),
            0,
            0
        )
    );
    Ok(())
}

#[test]
fn configured_secret_in_model_pin_is_denied() -> Result<(), String> {
    let mut f = PrivacyFixture::new()?;
    f.cfg.privacy.extra_secrets.push(SYNTHETIC_SECRET.into());
    f.cfg.endpoint =
        SystemOneEndpointConfig::validate_new("https://scorer.example", SYNTHETIC_SECRET, None);
    let rendered = state("SQL query", &f.cfg.privacy)?;

    let outcome = eval_privacy(&f, &rendered, candidate());

    assert_eq!(
        outcome,
        (
            Err(BatchRunError::Skipped(SkipReason::PreflightDenied)),
            0,
            0
        )
    );
    Ok(())
}

#[test]
fn bound_scope_digest_is_injective_across_colon_boundaries() -> Result<(), String> {
    let left = SessionRef::try_root(HarnessNamespace::Codex, ScopeKey::new("/repo:x", "y"), "s1")
        .map_err(|e| e.to_string())?;
    let right = SessionRef::try_root(HarnessNamespace::Codex, ScopeKey::new("/repo", "x:y"), "s1")
        .map_err(|e| e.to_string())?;

    let left_digest = scope_digest_for_bound(&left);
    let right_digest = scope_digest_for_bound(&right);

    assert_ne!(left_digest, right_digest);
    assert!(left_digest.starts_with("bound-v2:"));
    assert!(right_digest.starts_with("bound-v2:"));
    Ok(())
}
