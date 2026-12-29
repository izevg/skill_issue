//! Deterministic fakes for `ClockPort`, `ConfigPort`, `LibraryFsPort`, and lock-scoped `UpdatePort`.

use std::cell::RefCell;
use std::collections::BTreeMap;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    ArtifactStat, BackupCreateRequest, ClockPort, ConfigPort, EndpointPrivacyPolicy, GlobalConfig,
    GuardedReplaceRequest, LibraryFsPort, RawSkillFile, ReadFileResult, ScopedSkillRoot,
    SkillResourceReadRequest, SmokeCheckRequest, SystemOneEndpointConfig, UpdateInstallRequest,
    UpdateLockedOps, UpdatePort,
};
use skill_issue_domain::governor::ProjectInvocationOverride;
use skill_issue_domain::safety::{GuardedTargetSnapshot, PatchOutcome, ReplacementCapability};
use skill_issue_domain::update::{Event as UpdateEvent, Target, UpdateState, Version};

pub struct FixedClock(pub RefCell<u64>);

impl FixedClock {
    pub fn at(ms: u64) -> Self {
        Self(RefCell::new(ms))
    }

    pub fn set(&self, ms: u64) {
        *self.0.borrow_mut() = ms;
    }
}

impl ClockPort for FixedClock {
    fn now_ms(&self) -> u64 {
        *self.0.borrow()
    }
}

pub struct StaticConfig {
    pub global: GlobalConfig,
    pub project: Option<ProjectInvocationOverride>,
    pub endpoint: Result<SystemOneEndpointConfig, ApplicationError>,
    pub privacy: EndpointPrivacyPolicy,
}

impl StaticConfig {
    pub fn valid() -> Result<Self, String> {
        Ok(Self {
            global: super::test_global_config(),
            project: None,
            endpoint: Ok(super::test_endpoint()?),
            privacy: EndpointPrivacyPolicy::default(),
        })
    }
}

impl ConfigPort for StaticConfig {
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError> {
        Ok(self.global.clone())
    }

    fn load_project_override(
        &self,
        _canonical_repo_path: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError> {
        Ok(self.project)
    }

    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError> {
        self.endpoint.clone()
    }

    fn load_endpoint_privacy(
        &self,
        _endpoint_key: &str,
    ) -> Result<EndpointPrivacyPolicy, ApplicationError> {
        Ok(self.privacy.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsOpEvent {
    Backup(String),
    Replace {
        plan_id: String,
        backup_id: String,
        post_sha256: String,
    },
}

#[derive(Default)]
pub struct MemoryFs {
    pub scanned: RefCell<Vec<RawSkillFile>>,
    pub files: RefCell<BTreeMap<String, ReadFileResult>>,
    pub resources: RefCell<BTreeMap<(String, String), ReadFileResult>>,
    pub targets: RefCell<BTreeMap<String, (GuardedTargetSnapshot, ReplacementCapability)>>,
    pub stats: RefCell<BTreeMap<String, ArtifactStat>>,
    pub events: RefCell<Vec<FsOpEvent>>,
    pub fail_backup: RefCell<bool>,
}

impl LibraryFsPort for MemoryFs {
    fn scan_root(&self, _root: &ScopedSkillRoot) -> Result<Vec<RawSkillFile>, ApplicationError> {
        Ok(self.scanned.borrow().clone())
    }

    fn read_contained_file(
        &self,
        _root: &ScopedSkillRoot,
        rel_path: &str,
    ) -> Result<ReadFileResult, ApplicationError> {
        self.files
            .borrow()
            .get(rel_path)
            .cloned()
            .ok_or_else(|| ApplicationError::ResourceNotFound(rel_path.to_string()))
    }

    fn read_skill_resource_file(
        &self,
        req: &SkillResourceReadRequest,
    ) -> Result<ReadFileResult, ApplicationError> {
        let key = (
            req.skill_dir_rel_path.clone(),
            req.resource_rel_path.clone(),
        );
        self.resources
            .borrow()
            .get(&key)
            .cloned()
            .ok_or_else(|| ApplicationError::ResourceNotFound(req.resource_rel_path.clone()))
    }

    fn probe_target(
        &self,
        _scope_root_id: &str,
        _skill_id: &str,
        rel_path: &str,
    ) -> Result<(GuardedTargetSnapshot, ReplacementCapability), ApplicationError> {
        self.targets
            .borrow()
            .get(rel_path)
            .cloned()
            .ok_or_else(|| ApplicationError::ResourceNotFound(rel_path.to_string()))
    }

    fn sha256_hex(&self, bytes: &[u8]) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("sha256:fnv-{h:016x}")
    }

    fn create_durable_backup(&self, req: &BackupCreateRequest) -> Result<String, ApplicationError> {
        if *self.fail_backup.borrow() {
            return Err(ApplicationError::IoError("backup failed".into()));
        }
        let id = format!("bkp-{}", req.backup_dir_label);
        self.events.borrow_mut().push(FsOpEvent::Backup(id.clone()));
        Ok(id)
    }

    fn apply_guarded_replacement(
        &self,
        req: &GuardedReplaceRequest,
    ) -> Result<PatchOutcome, ApplicationError> {
        let post_sha256 = match &req.expected_post.image {
            skill_issue_domain::safety::FileImage::Present { sha256, .. } => sha256.clone(),
            skill_issue_domain::safety::FileImage::Absent => String::new(),
        };
        self.events.borrow_mut().push(FsOpEvent::Replace {
            plan_id: req.plan_id.clone(),
            backup_id: req.backup_id.clone(),
            post_sha256,
        });
        Ok(PatchOutcome::Applied)
    }

    fn stat_skill_artifact(
        &self,
        canonical_path: &str,
    ) -> Result<Option<ArtifactStat>, ApplicationError> {
        Ok(self.stats.borrow().get(canonical_path).cloned())
    }
}

pub struct MockUpdate {
    pub current: Version,
    pub target: Option<Target>,
    pub exe_path: String,
    pub state: RefCell<UpdateState>,
    pub latest: Result<Version, ApplicationError>,
    pub checksums: String,
    pub archive: Vec<u8>,
    pub computed_sha256: String,
    pub smoke_version: Result<Version, ApplicationError>,
    pub lock_entries: RefCell<usize>,
    pub fetch_calls: RefCell<usize>,
    pub smoke_calls: RefCell<usize>,
    pub install_calls: RefCell<Vec<UpdateInstallRequest>>,
    pub claimed_keys: RefCell<Vec<String>>,
}

struct MockLockedHandle<'a>(&'a MockUpdate);

impl UpdateLockedOps for MockLockedHandle<'_> {
    fn load_update_state(&mut self) -> Result<UpdateState, ApplicationError> {
        Ok(self.0.state.borrow().clone())
    }

    fn save_update_state(&mut self, state: &UpdateState) -> Result<(), ApplicationError> {
        *self.0.state.borrow_mut() = state.clone();
        Ok(())
    }

    fn fetch_latest_release(&mut self) -> Result<Version, ApplicationError> {
        *self.0.fetch_calls.borrow_mut() += 1;
        self.0.latest.clone()
    }

    fn fetch_checksums(&mut self, _version: &Version) -> Result<String, ApplicationError> {
        Ok(self.0.checksums.clone())
    }

    fn fetch_archive(
        &mut self,
        _version: &Version,
        _target: Target,
    ) -> Result<Vec<u8>, ApplicationError> {
        Ok(self.0.archive.clone())
    }

    fn sha256_hex(&self, _bytes: &[u8]) -> String {
        self.0.computed_sha256.clone()
    }

    fn smoke_check_archive(
        &mut self,
        _req: &SmokeCheckRequest,
    ) -> Result<Version, ApplicationError> {
        *self.0.smoke_calls.borrow_mut() += 1;
        self.0.smoke_version.clone()
    }

    fn replace_verified_binary(
        &mut self,
        req: &UpdateInstallRequest,
    ) -> Result<(), ApplicationError> {
        self.0.install_calls.borrow_mut().push(req.clone());
        Ok(())
    }
}

impl UpdatePort for MockUpdate {
    fn current_version(&self) -> Version {
        self.current
    }

    fn current_target(&self) -> Option<Target> {
        self.target
    }

    fn executable_path(&self) -> String {
        self.exe_path.clone()
    }

    fn with_update_lock(
        &self,
        op: &mut dyn FnMut(&mut dyn UpdateLockedOps) -> Result<(), ApplicationError>,
    ) -> Result<(), ApplicationError> {
        *self.lock_entries.borrow_mut() += 1;
        let mut handle = MockLockedHandle(self);
        op(&mut handle)
    }

    fn claim_pending_notice(
        &self,
        claim_key: &str,
    ) -> Result<Option<UpdateEvent>, ApplicationError> {
        if self.claimed_keys.borrow().contains(&claim_key.to_string()) {
            return Ok(None);
        }
        self.claimed_keys.borrow_mut().push(claim_key.to_string());
        Ok(self.state.borrow_mut().take_pending())
    }
}

pub fn build_snapshot(
    reg: &skill_issue_domain::session::SessionRegistry,
    session: &skill_issue_domain::session::SessionRef,
    now_ms: u64,
    anchor: Option<skill_issue_application::ports::SemanticAnchor>,
    covered: u64,
) -> Option<skill_issue_application::ports::SessionSnapshot> {
    let state = reg.sessions.get(&session.key)?;
    if state.session_ref() != session {
        return None;
    }
    let focus = reg.snapshot_focus(session, now_ms);
    let bindings = state
        .bindings
        .values()
        .filter(|b| b.generation == session.generation)
        .map(|b| skill_issue_application::ports::BindingSnapshot {
            key: b.key.clone(),
            status: b.status.clone(),
            delivered_via: b.delivered_via,
            score: b.score,
            last_recommended_turn: b.last_recommended_turn,
            reentry_armed: b.reentry_armed,
        })
        .collect();
    let has_material_delta = focus.as_ref().is_some_and(|f| (f.strong() & !covered) != 0);
    Some(skill_issue_application::ports::SessionSnapshot {
        session: session.clone(),
        catalog_revision: reg.catalog.revision,
        last_applied_turn_seq: state.last_applied_turn_seq,
        focus,
        has_material_delta,
        weak_touch_mask: 0,
        anchor,
        bindings,
    })
}

pub fn breaker_allows_debit(
    breakers: &BTreeMap<String, skill_issue_domain::breaker::BreakerState>,
    req: &skill_issue_application::ports::PostDebitRequest,
) -> bool {
    let Some(br) = breakers.get(&req.endpoint_key) else {
        return true;
    };
    let now_i64 = i64::try_from(req.grant.now_ms).unwrap_or(i64::MAX);
    match (&req.probe_fence, &br.mode) {
        (Some(fence), skill_issue_domain::breaker::BreakerMode::HalfOpen(lease)) => {
            fence.owner == lease.owner
                && fence.epoch == lease.epoch
                && now_i64 <= lease.lease_until_ms
        }
        (None, skill_issue_domain::breaker::BreakerMode::Closed) => {
            skill_issue_domain::breaker::allow_request(br, now_i64)
        }
        _ => false,
    }
}

pub fn record_commit_effects(
    commit: &skill_issue_application::ports::ScoredTurnCommit,
    anchors: &RefCell<
        BTreeMap<
            skill_issue_domain::session::SessionKey,
            skill_issue_application::ports::SemanticAnchor,
        >,
    >,
    covered_bits: &RefCell<BTreeMap<skill_issue_domain::session::SessionKey, u64>>,
    debounce: &RefCell<
        BTreeMap<
            skill_issue_domain::session::SessionKey,
            skill_issue_application::ports::DebounceMark,
        >,
    >,
) {
    if let Some(anchor) = commit.new_anchor.clone() {
        anchors
            .borrow_mut()
            .insert(commit.session.key.clone(), anchor);
    }
    if commit.consume_focus
        && let Some(focus) = commit.focus.as_ref()
    {
        let mut cov = covered_bits.borrow_mut();
        let entry = cov.entry(commit.session.key.clone()).or_insert(0);
        *entry = if commit.reset_covered {
            focus.strong()
        } else {
            *entry | focus.strong()
        };
    }
    if let Some(mark) = commit.debounce_mark.clone() {
        debounce
            .borrow_mut()
            .insert(commit.session.key.clone(), mark);
    }
}

pub fn apply_scored_in_reg(
    reg: &mut skill_issue_domain::session::SessionRegistry,
    commit: &skill_issue_application::ports::ScoredTurnCommit,
) -> skill_issue_domain::session::TransitionOutcome {
    reg.apply_turn_scored(
        &commit.session,
        &commit.prompt_id,
        commit.turn_seq,
        skill_issue_domain::session::ScoredTurn {
            catalog_revision: commit.catalog_revision,
            observations: &commit.observations,
            final_list: &commit.final_list,
            focus: if commit.consume_focus {
                commit.focus.as_ref()
            } else {
                None
            },
            reset_covered: commit.reset_covered,
            required_exit_bps: commit.required_exit_bps,
        },
        commit.event_ts_ms,
    )
}
