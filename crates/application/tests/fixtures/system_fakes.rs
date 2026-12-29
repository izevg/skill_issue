//! Deterministic fakes for `ClockPort`, `ConfigPort`, `LibraryFsPort`, and `UpdatePort`.

use std::cell::RefCell;
use std::collections::BTreeMap;

use skill_issue_application::ApplicationError;
use skill_issue_application::ports::{
    ArtifactStat, ClockPort, ConfigPort, EndpointPrivacyPolicy, GlobalConfig, LibraryFsPort,
    RawSkillFile, ReadFileResult, RepairApplyRequest, RepairApplyResult, ScopedSkillRoot,
    SystemOneEndpointConfig, UpdateInstallRequest, UpdatePort,
};
use skill_issue_domain::governor::ProjectInvocationOverride;
use skill_issue_domain::safety::{GuardedTargetSnapshot, PatchOutcome, ReplacementCapability};
use skill_issue_domain::update::{Target, UpdateState, Version};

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

#[derive(Default)]
pub struct MemoryFs {
    pub scanned: RefCell<Vec<RawSkillFile>>,
    pub files: RefCell<BTreeMap<String, ReadFileResult>>,
    pub targets: RefCell<BTreeMap<String, (GuardedTargetSnapshot, ReplacementCapability)>>,
    pub stats: RefCell<BTreeMap<String, ArtifactStat>>,
    pub repair_calls: RefCell<Vec<RepairApplyRequest>>,
    pub backup_written_before_apply: RefCell<bool>,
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

    fn apply_guarded_repair(
        &self,
        req: &RepairApplyRequest,
    ) -> Result<RepairApplyResult, ApplicationError> {
        *self.backup_written_before_apply.borrow_mut() = true;
        self.repair_calls.borrow_mut().push(req.clone());
        Ok(RepairApplyResult {
            backup_id: "bkp-001".into(),
            outcome: PatchOutcome::Applied,
        })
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
    pub fetch_calls: RefCell<usize>,
    pub install_calls: RefCell<Vec<UpdateInstallRequest>>,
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

    fn load_update_state(&self) -> Result<UpdateState, ApplicationError> {
        Ok(self.state.borrow().clone())
    }

    fn save_update_state(&self, state: &UpdateState) -> Result<(), ApplicationError> {
        *self.state.borrow_mut() = state.clone();
        Ok(())
    }

    fn fetch_latest_release(&self) -> Result<Version, ApplicationError> {
        *self.fetch_calls.borrow_mut() += 1;
        self.latest.clone()
    }

    fn fetch_checksums(&self, _version: &Version) -> Result<String, ApplicationError> {
        Ok(self.checksums.clone())
    }

    fn fetch_archive(
        &self,
        _version: &Version,
        _target: Target,
    ) -> Result<Vec<u8>, ApplicationError> {
        Ok(self.archive.clone())
    }

    fn sha256_hex(&self, _bytes: &[u8]) -> String {
        self.computed_sha256.clone()
    }

    fn install_verified_archive(&self, req: &UpdateInstallRequest) -> Result<(), ApplicationError> {
        self.install_calls.borrow_mut().push(req.clone());
        Ok(())
    }
}
