use std::{collections::BTreeMap, num::NonZeroU32, path::Path};

use serde::Deserialize;
use skill_issue_application::{
    ApplicationError,
    ports::{EndpointPrivacyPolicy, RootKind, ScopedSkillRoot},
};
use skill_issue_domain::governance::is_valid_namespace;
use skill_issue_domain::governor::{
    InvocationConfig, InvocationProfile, PostLimit, ProjectInvocationOverride,
};

use super::invalid;
use crate::digest::sha256_hex;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Settings {
    pub scorer: ScorerSettings,
    pub update: UpdateSettings,
    pub aliases: AliasOverlaySettings,
    pub roots: Vec<RootSetting>,
    pub projects: BTreeMap<String, ProjectSettings>,
    pub compat_tool_aliases: Option<bool>,
    pub compat_extended_fields: Option<bool>,
    pub expose_ranker: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct AliasOverlaySettings {
    pub enabled: Option<bool>,
    pub file: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct ScorerSettings {
    pub enabled: Option<bool>,
    pub invocation: InvocationSettings,
    pub privacy: BTreeMap<String, PrivacySettings>,
    pub state_max_chars: Option<usize>,
    pub shortlist_max: Option<usize>,
    pub ema_alpha_bps: Option<u16>,
    pub breaker_failure_threshold: Option<NonZeroU32>,
    pub timeout_hook_ms: Option<u64>,
    pub timeout_pull_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct UpdateSettings {
    pub check: Option<bool>,
    pub auto: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct ProjectSettings {
    pub scorer: ProjectScorerSettings,
    pub roots: Vec<RootSetting>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct ProjectScorerSettings {
    pub invocation: InvocationSettings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RootSetting {
    path: String,
    scope_kind: RootSettingKind,
    #[serde(default)]
    portable_namespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum RootSettingKind {
    Extra,
    Project,
}

impl RootSetting {
    pub(super) fn resolve(
        &self,
        project: Option<&str>,
    ) -> Result<ScopedSkillRoot, ApplicationError> {
        let (kind, prefix, priority) = match (&self.scope_kind, project) {
            (RootSettingKind::Extra, _) => (RootKind::Extra, "extra", 50),
            (RootSettingKind::Project, Some(_)) => (RootKind::Project, "project", 100),
            (RootSettingKind::Project, None) => {
                return Err(invalid("Project root requires a project table"));
            }
        };
        let root = canonical(Path::new(&self.path))?;
        if let Some(ns) = &self.portable_namespace
            && !is_valid_namespace(ns)
        {
            return Err(invalid(format!(
                "Invalid portable_namespace '{ns}' in central config"
            )));
        }
        let project = project.map(str::to_owned);
        let root_key = format!("{:?}", (project.as_deref(), root.as_str()));
        Ok(ScopedSkillRoot {
            scope_root_id: format!("{prefix}:{}", sha256_hex(root_key.as_bytes())),
            scope_kind: kind,
            project_key: project,
            root_path: root,
            priority,
            portable_namespace: self.portable_namespace.clone(),
        })
    }
}

pub(super) fn canonical(path: &Path) -> Result<String, ApplicationError> {
    if !path.is_absolute() {
        return Err(invalid("Central config paths must be absolute"));
    }
    dunce::canonicalize(path)
        .map_err(|error| invalid(error.to_string()))?
        .into_os_string()
        .into_string()
        .map_err(|_| invalid("Canonical path must be UTF-8"))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct InvocationSettings {
    profile: Option<Profile>,
    max_posts_per_turn: Option<Limit>,
    max_posts_per_minute: Option<Limit>,
    max_posts_per_session: Option<Limit>,
    debounce_ms: Option<u64>,
    cache_ttl_s: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Profile {
    EveryTurn,
    Adaptive,
    PullOnly,
}

impl From<Profile> for InvocationProfile {
    fn from(value: Profile) -> Self {
        match value {
            Profile::EveryTurn => Self::EveryTurn,
            Profile::Adaptive => Self::Adaptive,
            Profile::PullOnly => Self::PullOnly,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Limit {
    Finite(NonZeroU32),
    Named(Unlimited),
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Unlimited {
    Unlimited,
}

impl From<Limit> for PostLimit {
    fn from(value: Limit) -> Self {
        match value {
            Limit::Finite(cap) => Self::AtMost(cap),
            Limit::Named(Unlimited::Unlimited) => Self::Unlimited,
        }
    }
}

impl InvocationSettings {
    pub(super) fn partial(self) -> Result<ProjectInvocationOverride, ApplicationError> {
        Ok(ProjectInvocationOverride {
            profile: self.profile.map(Into::into),
            max_posts_per_turn: self.max_posts_per_turn.map(Into::into),
            max_posts_per_minute: self.max_posts_per_minute.map(Into::into),
            max_posts_per_session: self.max_posts_per_session.map(Into::into),
            debounce_ms: self.debounce_ms,
            cache_ttl_ms: self
                .cache_ttl_s
                .map(|seconds| {
                    seconds
                        .checked_mul(1_000)
                        .ok_or_else(|| invalid("cache_ttl_s overflows milliseconds"))
                })
                .transpose()?,
        })
    }

    pub(super) fn global(self) -> Result<InvocationConfig, ApplicationError> {
        let cfg = self.partial()?;
        Ok(InvocationConfig {
            profile: cfg.profile.unwrap_or(InvocationProfile::Adaptive),
            max_posts_per_turn: cfg.max_posts_per_turn.unwrap_or(PostLimit::AtMost(
                NonZeroU32::new(6).ok_or_else(|| invalid("Invalid turn default"))?,
            )),
            max_posts_per_minute: cfg.max_posts_per_minute.unwrap_or(PostLimit::AtMost(
                NonZeroU32::new(12).ok_or_else(|| invalid("Invalid minute default"))?,
            )),
            max_posts_per_session: cfg.max_posts_per_session.unwrap_or(PostLimit::AtMost(
                NonZeroU32::new(60).ok_or_else(|| invalid("Invalid session default"))?,
            )),
            debounce_ms: cfg.debounce_ms.unwrap_or(1_500),
            cache_ttl_ms: cfg.cache_ttl_ms.unwrap_or(300_000),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrivacySettings {
    policy_revision: Option<u32>,
    allow_current_request: Option<bool>,
    allow_catalog_metadata: Option<bool>,
    allow_project_instructions: Option<bool>,
    allow_dialogue_history: Option<bool>,
    allow_changed_paths: Option<bool>,
    allow_read_signals: Option<bool>,
    allow_doctor_probe: Option<bool>,
    allow_auth: Option<bool>,
    extra_secrets: Option<Vec<String>>,
}

impl From<PrivacySettings> for EndpointPrivacyPolicy {
    fn from(cfg: PrivacySettings) -> Self {
        let defaults = Self::default();
        Self {
            policy_revision: cfg.policy_revision.unwrap_or(defaults.policy_revision),
            allow_current_request: cfg
                .allow_current_request
                .unwrap_or(defaults.allow_current_request),
            allow_catalog_metadata: cfg
                .allow_catalog_metadata
                .unwrap_or(defaults.allow_catalog_metadata),
            allow_project_instructions: cfg
                .allow_project_instructions
                .unwrap_or(defaults.allow_project_instructions),
            allow_dialogue_history: cfg
                .allow_dialogue_history
                .unwrap_or(defaults.allow_dialogue_history),
            allow_changed_paths: cfg
                .allow_changed_paths
                .unwrap_or(defaults.allow_changed_paths),
            allow_read_signals: cfg
                .allow_read_signals
                .unwrap_or(defaults.allow_read_signals),
            allow_doctor_probe: cfg
                .allow_doctor_probe
                .unwrap_or(defaults.allow_doctor_probe),
            allow_auth: cfg.allow_auth.unwrap_or(defaults.allow_auth),
            extra_secrets: cfg.extra_secrets.unwrap_or_default(),
        }
    }
}
