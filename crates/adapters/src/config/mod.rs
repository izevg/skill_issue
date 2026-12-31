//! Strict, centralized configuration and operator-local paths.

mod endpoint;
mod overlay;
mod paths;
mod settings;

#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use skill_issue_application::{
    ApplicationError,
    ports::{
        AliasOverlayConfig, ConfigPort, EndpointPrivacyPolicy, GlobalConfig,
        SystemOneEndpointConfig,
    },
};
use skill_issue_domain::breaker::BreakerParams;
use skill_issue_domain::governor::{InvocationConfig, ProjectInvocationOverride};

pub use overlay::CentralAliasOverlayStore;
pub use paths::{
    AppPaths, ensure_disjoint_from_cache, ensure_not_inside_cache, resolve_canonical_prefix,
};
use settings::{ProjectSettings, Settings, canonical};
use skill_issue_application::ports::ScopedSkillRoot;

/// Central TOML loader. The injected path denotes the central file, regardless of CWD.
#[derive(Debug, Clone)]
pub struct CentralConfig {
    path: PathBuf,
    operator_home: Option<PathBuf>,
}

impl CentralConfig {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            operator_home: None,
        }
    }

    /// Binds global library readiness to the composition root's resolved operator home.
    pub fn with_operator_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.operator_home = Some(home.into());
        self
    }

    fn read(&self) -> Result<Loaded, ApplicationError> {
        if !self.path.is_absolute()
            || self
                .path
                .file_name()
                .is_none_or(|name| name.to_string_lossy().starts_with('.'))
        {
            return Err(invalid(
                "Supply an absolute path to the central config.toml",
            ));
        }
        let settings = match dunce::canonicalize(&self.path) {
            Ok(path) => read_settings(&path)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Settings::default(),
            Err(error) => return Err(ApplicationError::IoError(error.to_string())),
        };
        Loaded::from_settings(settings, &self.path)
    }
}

fn read_settings(path: &Path) -> Result<Settings, ApplicationError> {
    for ancestor in path.ancestors().skip(1) {
        match fs::symlink_metadata(ancestor.join(".git")) {
            Ok(_) => {
                return Err(invalid(
                    "The central config file must be outside project repositories",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ApplicationError::IoError(format!(
                    "Cannot inspect repository marker in {}: {error}",
                    ancestor.display()
                )));
            }
        }
    }
    if path
        .file_name()
        .is_none_or(|name| name.to_string_lossy().starts_with('.'))
    {
        return Err(invalid(
            "The central config file must not resolve to a dotfile",
        ));
    }
    let text =
        fs::read_to_string(path).map_err(|error| ApplicationError::IoError(error.to_string()))?;
    toml_edit::de::from_str(&text)
        .map_err(|error| invalid(format!("Invalid central config.toml: {}", error.message())))
}

struct Loaded {
    global: GlobalConfig,
    overrides: BTreeMap<String, ProjectInvocationOverride>,
    privacy: BTreeMap<String, EndpointPrivacyPolicy>,
}

impl Loaded {
    fn from_settings(settings: Settings, path: &Path) -> Result<Self, ApplicationError> {
        let scorer = settings.scorer;
        let invocation = scorer.invocation.global()?;
        let mut extra_roots = settings
            .roots
            .iter()
            .map(|root| root.resolve(None))
            .collect::<Result<Vec<_>, _>>()?;
        let overrides = project_overrides(settings.projects, invocation, &mut extra_roots)?;
        let mut breaker = BreakerParams::default();
        if let Some(limit) = scorer.breaker_failure_threshold {
            breaker.failure_threshold = limit.get();
        }
        let state_max_chars = scorer.state_max_chars.unwrap_or(6_000);
        let shortlist_max = scorer.shortlist_max.unwrap_or(64);
        let ema_alpha_bps = scorer.ema_alpha_bps.unwrap_or(7_000);
        let timeout_hook_ms = scorer.timeout_hook_ms.unwrap_or(2_500);
        let timeout_pull_ms = scorer.timeout_pull_ms.unwrap_or(3_000);
        validate_scorer_bounds(
            state_max_chars,
            shortlist_max,
            ema_alpha_bps,
            timeout_hook_ms,
            timeout_pull_ms,
        )?;
        let alias_overlay = AliasOverlayConfig {
            enabled: settings.aliases.enabled.unwrap_or(false),
            file: settings.aliases.file,
        };
        Ok(Self {
            global: GlobalConfig {
                config_path: path.display().to_string(),
                scorer_enabled: scorer.enabled.unwrap_or(true),
                invocation,
                policy: Default::default(),
                breaker,
                state_max_chars,
                shortlist_max,
                ema_alpha_bps,
                timeout_hook_ms,
                timeout_pull_ms,
                privacy: EndpointPrivacyPolicy::default(),
                update_check: settings.update.check.unwrap_or(true),
                update_auto: settings.update.auto.unwrap_or(true),
                no_update_env: update_opt_out(),
                extra_roots,
                alias_overlay,
            },
            overrides,
            privacy: scorer
                .privacy
                .into_iter()
                .map(|(key, value)| (key, value.into()))
                .collect(),
        })
    }
}

fn project_overrides(
    projects: BTreeMap<String, ProjectSettings>,
    invocation: InvocationConfig,
    roots: &mut Vec<ScopedSkillRoot>,
) -> Result<BTreeMap<String, ProjectInvocationOverride>, ApplicationError> {
    let mut overrides = BTreeMap::new();
    for (project, table) in projects {
        let key = canonical(Path::new(&project))?;
        let project_override = table.scorer.invocation.partial()?;
        invocation.tighten_for_project(&project_override)?;
        if overrides.insert(key.clone(), project_override).is_some() {
            return Err(invalid(
                "Multiple project tables resolve to the same canonical path",
            ));
        }
        for root in table.roots {
            roots.push(root.resolve(Some(&key))?);
        }
    }
    Ok(overrides)
}

impl ConfigPort for CentralConfig {
    fn global_skill_root_present(&self) -> Result<bool, ApplicationError> {
        let Some(home) = self.operator_home.clone().or_else(env::home_dir) else {
            return Ok(false);
        };
        match fs::metadata(home.join(".agents")) {
            Ok(metadata) => Ok(metadata.is_dir()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(ApplicationError::IoError(error.to_string())),
        }
    }

    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        self.read().map(|loaded| loaded.global)
    }

    fn load_project_override(
        &self,
        canonical_repo_path: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        let mut loaded = self.read()?;
        if loaded.overrides.is_empty() || canonical_repo_path.is_empty() {
            return Ok(None);
        }
        let key = canonical(Path::new(canonical_repo_path))?;
        Ok(loaded.overrides.remove(&key))
    }

    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        endpoint::load(|name| env::var(name))
    }

    fn load_endpoint_privacy(
        &self,
        endpoint_key: &str,
    ) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        let mut loaded = self.read()?;
        Ok(loaded
            .privacy
            .remove(endpoint_key)
            .unwrap_or(loaded.global.privacy))
    }
}

fn update_opt_out() -> bool {
    env::var_os("SKILL_ISSUE_NO_UPDATE").is_some_and(|value| {
        !matches!(
            value.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        )
    })
}

impl AppPaths {
    /// Resolve and validate the overlay only for explicit file operations and enabled reads.
    pub fn overlay_store(
        &self,
        cfg: &AliasOverlayConfig,
    ) -> Result<CentralAliasOverlayStore, ApplicationError> {
        let path = match cfg.file.as_deref() {
            Some(raw) => {
                if Path::new(raw).file_name() != Some(raw.as_ref()) || raw.starts_with('.') {
                    return Err(invalid(
                        "Alias overlay file must be a single non-dotfile name beside config.toml",
                    ));
                }
                self.config_file.with_file_name(raw)
            }
            None => self.aliases_file.clone(),
        };
        if path == self.config_file {
            return Err(invalid(
                "The alias overlay must be separate from config.toml",
            ));
        }
        CentralAliasOverlayStore::new(path, &self.backups_dir, &self.cache_dir)
    }
}

fn validate_scorer_bounds(
    state_max_chars: usize,
    shortlist_max: usize,
    ema_alpha_bps: u16,
    timeout_hook_ms: u64,
    timeout_pull_ms: u64,
) -> Result<(), ApplicationError> {
    if state_max_chars < 1_000 || !(1..=128).contains(&shortlist_max) || ema_alpha_bps > 10_000 {
        return Err(invalid(
            "Scorer state, shortlist or EMA setting is out of range",
        ));
    }
    if timeout_hook_ms < 250 || timeout_pull_ms == 0 {
        return Err(invalid("Scorer timeouts are out of range"));
    }
    Ok(())
}

fn invalid(detail: impl Into<String>) -> ApplicationError {
    ApplicationError::InvalidArgs(detail.into())
}
