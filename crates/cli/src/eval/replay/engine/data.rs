use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use serde_json::Value;
use skill_issue_adapters::{
    config::CentralConfig, library_fs::ContainedLibraryFs, scorer_cache::SqliteScorerCache,
    sqlite_store::SqliteStore,
};
use skill_issue_application::{
    ApplicationError,
    library::{IndexDeps, index_library},
    ports::{
        ClockPort, ConfigPort, EndpointPrivacyPolicy, GlobalConfig, RootKind, ScopedSkillRoot,
        ScoredCandidateItem, ScorerWireOutcome, SystemOneEndpointConfig, SystemOneScorerPort,
    },
    pull::{LoadDeps, SearchDeps},
};
use skill_issue_domain::{
    activation::quantize_score_bps,
    governor::{PostLimit, ProjectInvocationOverride},
    session::SessionRef,
};
use tempfile::TempDir;

use crate::{output::Failure, runtime::Local};

use super::{
    super::{
        super::fixtures::{array, field, text},
        validation::{optional_array, rooted},
    },
    live::{LiveScorer, OnlineBudget},
    stub::{Stub, Trace},
};

#[derive(Default)]
pub(super) struct ReplayClock(AtomicU64);

impl ReplayClock {
    pub fn set(&self, value: u64) {
        self.0.store(value, Ordering::Relaxed);
    }
}

impl ClockPort for ReplayClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

pub(super) struct Config {
    global: GlobalConfig,
    endpoint: SystemOneEndpointConfig,
    central: CentralConfig,
    offline: bool,
}

impl ConfigPort for Config {
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        Ok(self.global.clone())
    }
    fn load_project_override(
        &self,
        project: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        self.central.load_project_override(project)
    }
    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        Ok(self.endpoint.clone())
    }
    fn load_endpoint_privacy(
        &self,
        endpoint: &str,
    ) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        if self.offline {
            return Ok(EndpointPrivacyPolicy {
                allow_project_instructions: true,
                ..EndpointPrivacyPolicy::default()
            });
        }
        self.central.load_endpoint_privacy(endpoint)
    }
}

pub(super) struct Engine<'a> {
    _dir: TempDir,
    pub base: PathBuf,
    pub store: SqliteStore,
    pub fs: ContainedLibraryFs,
    pub roots: Vec<ScopedSkillRoot>,
    pub clock: Arc<ReplayClock>,
    pub sessions: BTreeMap<String, SessionRef>,
    pub skill_paths: BTreeMap<String, PathBuf>,
    pub config: Config,
    pub stub: Stub<'a>,
    pub harness_snapshots: &'a [Value],
    cache: SqliteScorerCache,
    live: Option<LiveScorer>,
}

impl<'a> Engine<'a> {
    pub fn new(
        local: &Local,
        row: &'a Value,
        budget: Option<Arc<OnlineBudget>>,
    ) -> Result<Self, Failure> {
        let offline = budget.is_none();
        let dir = tempfile::tempdir()?;
        let base = dunce::canonicalize(dir.path())?;
        let (roots, skill_paths) = materialize_catalog(&base, row)?;
        materialize_projects(&base, row)?;
        let fs = ContainedLibraryFs::new(roots.clone(), base.join("backups"))?
            .with_cache_dir(base.join("cache"))?;
        let clock = Arc::new(ReplayClock::default());
        let store = SqliteStore::open_with_clock(base.join("state.db"), clock.clone())?;
        let cache = SqliteScorerCache::new(base.join("cache/scores.db"));
        let config = configuration(local, row, offline)?;
        let live = budget.map(|budget| LiveScorer::new(Arc::clone(&clock), budget));
        let engine = Self {
            _dir: dir,
            base,
            store,
            fs,
            roots,
            clock,
            config,
            cache,
            skill_paths,
            sessions: BTreeMap::new(),
            stub: Stub::new(optional_array(&row["scorer_stub"], "responses")),
            harness_snapshots: optional_array(row, "harness_config_snapshots"),
            live,
        };
        engine.index()?;
        Ok(engine)
    }

    pub fn begin_turn(&self, turn: &str) {
        if let Some(live) = &self.live {
            live.begin();
        } else {
            self.stub.begin(turn);
        }
    }

    pub fn take_trace(&self) -> Trace {
        if let Some(live) = &self.live {
            live.trace()
        } else {
            self.stub.trace()
        }
    }

    pub fn send_wire(
        &self,
        kind: &str,
        candidates: &[ScoredCandidateItem],
        group: u32,
        body: &str,
    ) -> ScorerWireOutcome {
        if let Some(live) = &self.live {
            live.send(kind, candidates, group, body)
        } else {
            self.stub.send(kind, candidates, group, body)
        }
    }

    pub fn search(&self) -> SearchDeps<'_> {
        let scorer: &dyn SystemOneScorerPort = match &self.live {
            Some(live) => live,
            None => &self.stub,
        };
        SearchDeps {
            store: &self.store,
            config: &self.config,
            scorer,
            cache: &self.cache,
            clock: self.clock.as_ref(),
        }
    }

    pub fn load(&self) -> LoadDeps<'_> {
        LoadDeps {
            store: &self.store,
            fs: &self.fs,
            clock: self.clock.as_ref(),
        }
    }

    pub fn index(&self) -> Result<(), Failure> {
        index_library(
            &IndexDeps {
                store: &self.store,
                fs: &self.fs,
            },
            &self.roots,
        )?;
        Ok(())
    }
}

fn materialize_catalog(
    base: &Path,
    row: &Value,
) -> Result<(Vec<ScopedSkillRoot>, BTreeMap<String, PathBuf>), Failure> {
    let mut catalogs = BTreeMap::new();
    let mut skill_paths = BTreeMap::new();
    for skill in array(row, "skill_catalog")? {
        let (path, root) = skill_file(base, skill)?;
        skill_paths.insert(field(skill, "skill_id")?.into(), path);
        catalogs.insert(root.scope_root_id.clone(), root);
    }
    Ok((catalogs.into_values().collect(), skill_paths))
}

fn materialize_projects(base: &Path, row: &Value) -> Result<(), Failure> {
    for context in array(row, "project_contexts")? {
        let scope = project(base, context)?;
        fs::create_dir_all(&scope)?;
        fs::write(scope.join("AGENTS.md"), text(context, "agents_md")?)?;
        fs::write(scope.join("README.md"), text(context, "readme_md")?)?;
    }
    Ok(())
}

fn configuration(local: &Local, row: &Value, offline: bool) -> Result<Config, Failure> {
    let mut global = local.config.load_global_config()?;
    // Replay models fixture policy. The operator's breaker governs physical sends separately.
    global.breaker = Default::default();
    let endpoint = if offline {
        let pin = row["scorer_stub"]["endpoint_pin"]
            .as_str()
            .unwrap_or("fixture@1.0.0");
        global.scorer_enabled = true;
        global.invocation.max_posts_per_session = PostLimit::Unlimited;
        global.invocation.max_posts_per_minute = PostLimit::Unlimited;
        global.invocation.max_posts_per_turn = PostLimit::Unlimited;
        SystemOneEndpointConfig::validate_new("http://127.0.0.1:1", pin, None)?
    } else {
        local.config.load_endpoint_config()?
    };
    let options = &row["runtime_config"];
    global.shortlist_max = usize_field(options, "shortlist_m", global.shortlist_max);
    global.policy.max_required = usize_field(options, "max_required", global.policy.max_required);
    global.policy.max_optional = usize_field(options, "max_optional", global.policy.max_optional);
    if let Some(number) = options["required_threshold"].as_f64() {
        global.policy.req_enter_bps = quantize_score_bps(number).map_err(ApplicationError::from)?;
        global.policy.req_exit_bps = global.policy.req_exit_bps.min(global.policy.req_enter_bps);
    }
    if let Some(number) = options["optional_threshold"].as_f64() {
        global.policy.opt_enter_bps = quantize_score_bps(number).map_err(ApplicationError::from)?;
        global.policy.opt_exit_bps = global.policy.opt_exit_bps.min(global.policy.opt_enter_bps);
    }
    global.policy.validate().map_err(ApplicationError::from)?;
    Ok(Config {
        global,
        endpoint,
        central: local.config.clone(),
        offline,
    })
}

fn usize_field(value: &Value, name: &str, default: usize) -> usize {
    value[name]
        .as_u64()
        .map_or(default, |number| usize::try_from(number).unwrap_or(default))
}

pub(super) fn project(base: &Path, event: &Value) -> Result<PathBuf, Failure> {
    let Some(root) = event["repo_root"].as_str() else {
        return Ok(base.into());
    };
    let worktree = field(event, "worktree_id")?;
    rooted(base, &format!("{root}/{worktree}"))
}

pub(in crate::eval::replay::engine) fn to_fixture_path(
    base: &Path,
    path: &Path,
) -> Result<String, Failure> {
    let relative = match path.strip_prefix(base) {
        Ok(relative) => relative.to_path_buf(),
        Err(_) => dunce::canonicalize(path)?
            .strip_prefix(base)
            .map(Path::to_path_buf)
            .map_err(|_| Failure::usage("Replay path escapes fixture base"))?,
    };
    let normalized = relative.to_string_lossy().replace('\\', "/");
    Ok(format!("/fixture/{normalized}"))
}

fn skill_file(base: &Path, skill: &Value) -> Result<(PathBuf, ScopedSkillRoot), Failure> {
    let path = rooted(base, field(skill, "path")?)?;
    write_artifacts(&path, skill)?;
    let root = fixture_root(base, &path)?;
    Ok((path, root))
}

fn fixture_root(base: &Path, path: &Path) -> Result<ScopedSkillRoot, Failure> {
    let root = path
        .strip_prefix(base)
        .map_err(|_| Failure::usage("Invalid skill root"))?
        .components()
        .next()
        .ok_or_else(|| Failure::usage("Missing skill root"))?;
    let root_path = base.join(root.as_os_str());
    let is_global = root.as_os_str() == ".agents";
    let kind = if is_global {
        RootKind::Global
    } else {
        RootKind::Extra
    };
    let root_id = if is_global {
        "global".into()
    } else {
        format!("extra:{}", root.as_os_str().to_string_lossy())
    };
    let root = ScopedSkillRoot {
        scope_root_id: root_id,
        scope_kind: kind,
        project_key: None,
        root_path: root_path.to_string_lossy().into_owned(),
        priority: if is_global { 10 } else { 50 },
        portable_namespace: is_global.then(|| "global".into()),
    };
    Ok(root)
}

fn write_artifacts(path: &Path, skill: &Value) -> Result<(), Failure> {
    let parent = path
        .parent()
        .ok_or_else(|| Failure::usage("Missing skill directory"))?;
    #[cfg(unix)]
    if let Some(link) = skill["symlink_target"].as_str() {
        return fixture_symlink(parent, link);
    }
    fs::create_dir_all(parent)?;
    fs::write(path, text(skill, "raw_markdown")?)?;
    if let Some(resources) = skill["resource_contents"].as_object() {
        for (relative, content) in resources {
            write_resource(&parent.join(relative), content)?;
        }
    }
    Ok(())
}

fn write_resource(file: &Path, content: &Value) -> Result<(), Failure> {
    let directory = file
        .parent()
        .ok_or_else(|| Failure::usage("Invalid resource path"))?;
    let bytes = content
        .as_str()
        .ok_or_else(|| Failure::usage("Invalid resource bytes"))?;
    fs::create_dir_all(directory)?;
    fs::write(file, bytes)?;
    Ok(())
}

#[cfg(unix)]
fn fixture_symlink(parent: &Path, link: &str) -> Result<(), Failure> {
    let directory = parent
        .parent()
        .ok_or_else(|| Failure::usage("Missing symlink parent"))?;
    fs::create_dir_all(directory)?;
    let target = if link.ends_with("/loop-link") {
        "loop-link"
    } else {
        "/fixture-outside-operator-library"
    };
    std::os::unix::fs::symlink(target, parent)?;
    Ok(())
}

#[cfg(test)]
mod tests;
