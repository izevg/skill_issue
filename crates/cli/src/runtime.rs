use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use skill_issue_adapters::{
    clock::SystemClock,
    config::{AppPaths, CentralAliasOverlayStore, CentralConfig},
    library_fs::ContainedLibraryFs,
    scorer_cache::SqliteScorerCache,
    sqlite_store::SqliteStore,
    systemone::SystemOneClient,
    update::SelfUpdater,
};
use skill_issue_application::{
    ApplicationError,
    admin::DoctorDeps,
    library::{AuditDeps, GovernanceAuditReport, IndexDeps, audit_library, index_library},
    ports::{
        AliasOverlayConfig, AliasOverlayStorePort, ConfigPort, RootKind, ScopedSkillRoot,
        StateStorePort,
    },
    pull::{LoadDeps, SearchDeps},
    scoring::validate_startup_config,
};
use skill_issue_domain::update::Version;

use crate::{TARGET, VERSION, output::Failure};

#[cfg(test)]
#[path = "runtime/tests.rs"]
mod tests;

#[cfg(test)]
pub(crate) fn test_local(base: &Path) -> Local {
    let paths = AppPaths {
        config_file: base.join("config.toml"),
        aliases_file: base.join("aliases.toml"),
        state_db: base.join("state.db"),
        data_dir: base.join("data"),
        backups_dir: base.join("data/backups"),
        cache_dir: base.join("cache"),
        global_skill_root: base.join("home/.agents"),
    };
    let config = CentralConfig::new(&paths.config_file).with_operator_home(base.join("home"));
    Local { paths, config }
}

#[derive(Clone)]
pub(crate) struct Local {
    pub paths: AppPaths,
    pub config: CentralConfig,
}

impl Local {
    pub fn discover() -> Result<Self, Failure> {
        let paths = AppPaths::discover()?;
        let config =
            CentralConfig::new(&paths.config_file).with_operator_home(operator_home(&paths)?);
        Ok(Self { paths, config })
    }

    pub fn setup_env(&self) -> Result<skill_issue_setup::Env, Failure> {
        Ok(skill_issue_setup::Env {
            home: Some(operator_home(&self.paths)?.into()),
            data_dir: Some(self.paths.data_dir.clone()),
            ..skill_issue_setup::Env::from_process()
        })
    }

    pub fn gated() -> Result<Self, Failure> {
        let local = Self::discover()?;
        validate_startup_config(&local.config)?;
        Ok(local)
    }

    pub fn updater(&self) -> Result<SelfUpdater, Failure> {
        let version = Version::parse(VERSION)
            .map_err(|_| Failure::unavailable("Invalid compiled release version"))?;
        let updater = SelfUpdater::new(&self.paths.cache_dir, version, env::current_exe()?)?;
        #[cfg(debug_assertions)]
        if let Ok(base) = env::var("SKILL_ISSUE_UPDATE_TEST_BASE") {
            return Ok(updater.with_test_base(&base)?);
        }
        Ok(updater)
    }

    fn roots(
        &self,
        global: &ScopedSkillRoot,
    ) -> Result<(Vec<ScopedSkillRoot>, AliasOverlayConfig), Failure> {
        let config = self.config.load_global_config()?;
        let mut roots = config.extra_roots;
        match fs::metadata(&global.root_path) {
            Ok(metadata) if metadata.is_dir() => roots.push(global.clone()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok((roots, config.alias_overlay))
    }
}

pub(crate) struct Runtime {
    pub local: Local,
    pub store: SqliteStore,
    pub fs: ContainedLibraryFs,
    pub global_root: ScopedSkillRoot,
    pub roots: Vec<ScopedSkillRoot>,
    pub clock: SystemClock,
    pub aliases: AliasOverlayConfig,
    project: String,
    cache: SqliteScorerCache,
    scorer: SystemOneClient,
}

impl Runtime {
    pub fn open(local: Local) -> Result<Self, Failure> {
        let global_root = ScopedSkillRoot {
            scope_root_id: "global".into(),
            scope_kind: RootKind::Global,
            project_key: None,
            root_path: path_text(&local.paths.global_skill_root)?,
            priority: 10,
            portable_namespace: Some("global".into()),
        };
        let store = SqliteStore::open(&local.paths.state_db)?;
        let project = path_text(&current_project()?)?;
        Self::compose(local, store, global_root, project)
    }

    pub fn refresh(&self) -> Result<Self, Failure> {
        Self::compose(
            self.local.clone(),
            self.store.clone(),
            self.global_root.clone(),
            self.project.clone(),
        )
    }

    fn compose(
        local: Local,
        store: SqliteStore,
        global_root: ScopedSkillRoot,
        project: String,
    ) -> Result<Self, Failure> {
        let (roots, aliases) = local.roots(&global_root)?;
        let fs = ContainedLibraryFs::new(roots.clone(), &local.paths.backups_dir)?
            .with_cache_dir(&local.paths.cache_dir)?;
        let cache = SqliteScorerCache::new(local.paths.scorer_cache_db());
        if !aliases.enabled && store.has_overlay_projection()? {
            index_library(
                &IndexDeps {
                    store: &store,
                    fs: &fs,
                },
                &roots,
            )?;
        }
        Ok(Self {
            local,
            store,
            fs,
            global_root,
            roots,
            aliases,
            cache,
            project,
            clock: SystemClock,
            scorer: SystemOneClient,
        })
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    pub fn search(&self) -> SearchDeps<'_> {
        SearchDeps {
            store: &self.store,
            config: &self.local.config,
            cache: &self.cache,
            scorer: &self.scorer,
            clock: &self.clock,
        }
    }

    pub fn load(&self) -> LoadDeps<'_> {
        LoadDeps {
            store: &self.store,
            fs: &self.fs,
            clock: &self.clock,
        }
    }

    pub fn index(&self) -> IndexDeps<'_> {
        IndexDeps {
            store: &self.store,
            fs: &self.fs,
        }
    }

    pub fn enabled_overlay(&self) -> Result<Option<CentralAliasOverlayStore>, Failure> {
        Ok(self
            .aliases
            .enabled
            .then(|| self.local.paths.overlay_store(&self.aliases))
            .transpose()?)
    }

    pub fn audit(&self, project: &str) -> Result<GovernanceAuditReport, Failure> {
        let overlay = self.enabled_overlay()?;
        let deps = AuditDeps {
            store: &self.store,
            fs: &self.fs,
            overlay: overlay.as_ref().map(|s| s as &dyn AliasOverlayStorePort),
        };
        Ok(audit_library(
            &deps,
            &self.roots,
            project,
            self.aliases.enabled,
        )?)
    }

    pub fn doctor(&self) -> DoctorDeps<'_> {
        DoctorDeps {
            store: &self.store,
            scorer: &self.scorer,
            config: &self.local.config,
            clock: &self.clock,
        }
    }

    pub fn root_for(&self, project: &str, skill: &str) -> Result<ScopedSkillRoot, Failure> {
        let record = self
            .store
            .load_skill_record(project, skill)?
            .ok_or_else(|| ApplicationError::SkillNotFound(skill.into()))?;
        self.roots
            .iter()
            .find(|root| root.scope_root_id == record.key.scope_root_id)
            .cloned()
            .ok_or_else(|| ApplicationError::SkillNotFound(skill.into()).into())
    }
}

fn operator_home(paths: &AppPaths) -> Result<&Path, Failure> {
    paths
        .global_skill_root
        .parent()
        .ok_or_else(|| Failure::unavailable("Cannot determine the operator's home directory"))
}

pub(crate) fn current_project() -> Result<PathBuf, Failure> {
    Ok(crate::project::resolve_project_root(&env::current_dir()?)?)
}

fn path_text(path: &Path) -> Result<String, Failure> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Failure::unavailable("Filesystem path is not valid UTF-8"))
}

pub(crate) fn id(
    fill: impl FnOnce(&mut [u8]) -> Result<(), getrandom::Error>,
) -> Result<u64, Failure> {
    let mut bytes = [0; 8];
    fill(&mut bytes).map_err(|_| Failure::unavailable("Operating system entropy unavailable"))?;
    Ok(u64::from_le_bytes(bytes) & i64::MAX as u64)
}

pub(crate) fn verify_unbound() -> Result<(), ApplicationError> {
    if env::var_os("SKILL_ISSUE_SESSION_TOKEN").is_some() {
        return Err(ApplicationError::SessionBindingConflict(
            "No verified launcher channel".into(),
        ));
    }
    Ok(())
}

pub(crate) fn build_target() -> &'static str {
    TARGET
}
