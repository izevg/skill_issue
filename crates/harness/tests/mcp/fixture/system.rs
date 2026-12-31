use std::num::NonZeroU32;

use skill_issue_application::{
    ApplicationError,
    ports::{
        CacheLookupError, ChoiceGroupRequest, ClockPort, ConfigPort, DoctorProbeRequest,
        EndpointPrivacyPolicy, GlobalConfig, NoulChunkRequest, ScorerCachePort, ScorerChunkResult,
        ScorerWireOutcome, SystemOneEndpointConfig, SystemOneScorerPort,
    },
};
use skill_issue_domain::governor::{
    AbstractCacheKey, CacheBatch, CachedObservation, InvocationConfig, InvocationProfile,
    PostLimit, ProjectInvocationOverride,
};

pub struct Runtime {
    scorer_enabled: bool,
    url: &'static str,
    outcome: ScorerWireOutcome,
}

impl Runtime {
    pub fn offline() -> Self {
        Self {
            scorer_enabled: false,
            url: "https://scorer.invalid",
            outcome: ScorerWireOutcome::Timeout,
        }
    }

    pub fn bad_scorer() -> Self {
        Self {
            scorer_enabled: true,
            url: "",
            outcome: ScorerWireOutcome::Timeout,
        }
    }

    pub fn scored(score: u16) -> Self {
        Self {
            scorer_enabled: true,
            url: "https://scorer.invalid",
            outcome: ScorerWireOutcome::Scores(ScorerChunkResult {
                observations: vec![CachedObservation {
                    handle: 0,
                    score_bps: score,
                    group_id: 0,
                    none_bps: None,
                }],
            }),
        }
    }
}

impl ClockPort for Runtime {
    fn now_ms(&self) -> u64 {
        1_000
    }
}

impl ConfigPort for Runtime {
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        Ok(GlobalConfig {
            config_path: "/config/skill-issue.toml".into(),
            scorer_enabled: self.scorer_enabled,
            invocation: InvocationConfig {
                profile: InvocationProfile::Adaptive,
                max_posts_per_turn: PostLimit::AtMost(NonZeroU32::MIN),
                max_posts_per_minute: PostLimit::Unlimited,
                max_posts_per_session: PostLimit::Unlimited,
                debounce_ms: 1_500,
                cache_ttl_ms: 0,
            },
            policy: Default::default(),
            breaker: Default::default(),
            state_max_chars: 6_000,
            shortlist_max: 64,
            ema_alpha_bps: 10_000,
            timeout_hook_ms: 2_500,
            timeout_pull_ms: 3_000,
            privacy: Default::default(),
            update_check: false,
            update_auto: false,
            no_update_env: false,
            extra_roots: vec![],
            alias_overlay: Default::default(),
        })
    }

    fn load_project_override(
        &self,
        _project: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        Ok(None)
    }

    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        SystemOneEndpointConfig::validate_new(self.url, "systemone-2026-10", None)
    }

    fn load_endpoint_privacy(&self, _key: &str) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        Ok(EndpointPrivacyPolicy::default())
    }
}

impl ScorerCachePort for Runtime {
    fn batch_key_digest(&self, key: &AbstractCacheKey) -> String {
        format!(
            "v2:{}:{}:{}",
            key.endpoint_key, key.scope_digest, key.rendered_state
        )
    }

    fn hash_topic_token(&self, scope_key: &str, token: &str) -> String {
        format!("t1:{scope_key}#{token}")
    }

    fn get_cached_batch(
        &self,
        _key: &AbstractCacheKey,
    ) -> Result<Option<CacheBatch>, CacheLookupError> {
        Ok(None)
    }

    fn put_cached_batch(&self, _batch: &CacheBatch) -> Result<(), CacheLookupError> {
        Err(CacheLookupError {
            detail: "unexpected scorer cache write".into(),
        })
    }
}

impl SystemOneScorerPort for Runtime {
    fn score_noul_chunk(&self, _req: &NoulChunkRequest) -> ScorerWireOutcome {
        self.outcome.clone()
    }
    fn score_choice_group(&self, _req: &ChoiceGroupRequest) -> ScorerWireOutcome {
        ScorerWireOutcome::Timeout
    }
    fn probe_endpoint(&self, _req: &DoctorProbeRequest) -> ScorerWireOutcome {
        ScorerWireOutcome::Timeout
    }
}
