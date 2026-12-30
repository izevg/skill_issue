//! Clock, centralized config, library filesystem, and lock-scoped self-update ports.

use skill_issue_domain::activation::PolicyParams;
use skill_issue_domain::breaker::BreakerParams;
use skill_issue_domain::governor::{InvocationConfig, ProjectInvocationOverride};
use skill_issue_domain::safety::{
    GuardedTargetSnapshot, ObjId, PatchOutcome, ReplacementCapability, WalkStepObservation,
};
use skill_issue_domain::update::{Event as UpdateEvent, Target, UpdateState, Version};

use super::governance::AliasOverlayConfig;
use super::scorer::{EndpointPrivacyPolicy, SystemOneEndpointConfig};
use super::storage::{ResourceEntry, SkillIssueRecord};
use crate::ApplicationError;

/// Monotonic/wall clock source injected into use cases.
pub trait ClockPort {
    /// Returns current timestamp in milliseconds since Unix epoch.
    fn now_ms(&self) -> u64;
}

/// Registered skill root kind enforcing shadowing priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    /// Canonical user-global root (`~/.agents`, priority 10).
    Global,
    /// Additive extra root (priority 50).
    Extra,
    /// Project-scoped root (priority 100).
    Project,
}

/// Configured trusted skill root descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedSkillRoot {
    /// Stable root identifier (`global`, `extra:*`, `project:*`).
    pub scope_root_id: String,
    /// Root classification determining shadowing priority.
    pub scope_kind: RootKind,
    /// Optional owning project key (`None` for global and user-global extras).
    pub project_key: Option<String>,
    /// Canonical filesystem path of the root handle.
    pub root_path: String,
    /// Shadowing priority (`project=100`, `extra=50`, `global=10`).
    pub priority: u16,
    /// Optional explicit portable namespace mapped uniquely 1-to-1 to this root.
    pub portable_namespace: Option<String>,
}

/// Loaded central user configuration (`~/.config/skill-issue/config.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalConfig {
    /// Path to central `config.toml`.
    pub config_path: String,
    /// Whether online scoring is enabled (`false` selects explicit offline mode).
    pub scorer_enabled: bool,
    /// Effective global invocation governor limits.
    pub invocation: InvocationConfig,
    /// Activation threshold and frame budget policy.
    pub policy: PolicyParams,
    /// Circuit breaker parameters.
    pub breaker: BreakerParams,
    /// Maximum judge state character budget (`>= 1000`).
    pub state_max_chars: usize,
    /// Maximum Stage 1 shortlist size (`<= 128`).
    pub shortlist_max: usize,
    /// EMA smoothing factor in basis points `[0..=10_000]`.
    pub ema_alpha_bps: u16,
    /// Foreground hook timeout in milliseconds.
    pub timeout_hook_ms: u64,
    /// Pull search timeout in milliseconds.
    pub timeout_pull_ms: u64,
    /// Default endpoint privacy settings.
    pub privacy: EndpointPrivacyPolicy,
    /// Global `[update] check` switch.
    pub update_check: bool,
    /// Global `[update] auto` switch.
    pub update_auto: bool,
    /// True when `SKILL_ISSUE_NO_UPDATE` opt-out env var is active.
    pub no_update_env: bool,
    /// Additive scoped roots declared in central config.
    pub extra_roots: Vec<ScopedSkillRoot>,
    /// Central third-party alias overlay configuration beside `config.toml`.
    pub alias_overlay: AliasOverlayConfig,
}

/// Centralized config loader port (never reads dotfiles inside project repos).
pub trait ConfigPort {
    /// Whether the operator's unified global skill root is present.
    fn global_skill_root_present(&self) -> Result<bool, ApplicationError> {
        Ok(false)
    }

    /// Loads central `~/.config/skill-issue/config.toml` merged with compiled defaults.
    fn load_global_config(&self) -> Result<GlobalConfig, ApplicationError>;
    /// Loads tightening-only `[projects."<canonical_repo_path>"]` override if configured.
    fn load_project_override(
        &self,
        canonical_repo_path: &str,
    ) -> Result<Option<ProjectInvocationOverride>, ApplicationError>;
    /// Loads and validates mandatory `SYSTEMONE_MODEL_URL`, `SYSTEMONE_MODEL_PIN`, and optional key.
    fn load_endpoint_config(&self) -> Result<SystemOneEndpointConfig, ApplicationError>;
    /// Loads per-endpoint privacy policy (`[scorer.privacy."<endpoint_key>"]`).
    fn load_endpoint_privacy(
        &self,
        endpoint_key: &str,
    ) -> Result<EndpointPrivacyPolicy, ApplicationError>;
}

/// Raw skill file bundle yielded by `LibraryFsPort::scan_root`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSkillFile {
    /// Root identifier this file was scanned from.
    pub root_id: String,
    /// Skill directory slug used as fallback identifier.
    pub dir_slug: String,
    /// Normalized relative path to `SKILL.md`.
    pub rel_path: String,
    /// Opened root directory object identity.
    pub root_obj_id: ObjId,
    /// Root display segment name for `walk_observations`.
    pub root_name: String,
    /// Opened `SKILL.md` file object identity.
    pub file_obj_id: ObjId,
    /// No-follow walk observations proving containment inside the root.
    pub observations: Vec<WalkStepObservation>,
    /// Verbatim UTF-8 contents of `SKILL.md`.
    pub content: String,
    /// SHA-256 hex digest of `content`.
    pub file_sha256: String,
    /// Versioned catalog content fingerprint (`skill-content-v1`).
    pub content_fingerprint: String,
    /// Byte count of `content`.
    pub bytes: u64,
    /// Indexed sibling resources under the skill directory.
    pub resources: Vec<ResourceEntry>,
}

/// Stat metadata for verifying a native tool read against an active catalog artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactStat {
    /// SHA-256 digest of file contents.
    pub digest: String,
    /// Opened file handle ID.
    pub file_handle: u64,
    /// Total UTF-8 byte count.
    pub utf8_bytes: u64,
    /// Canonical filesystem path of the artifact.
    pub canonical_path: String,
}

/// Result of reading a single contained file through `LibraryFsPort`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFileResult {
    /// File contents as UTF-8 text.
    pub content: String,
    /// SHA-256 hex digest of the staged file bytes.
    pub sha256: String,
    /// Total byte length of the staged file.
    pub total_bytes: u64,
    /// Root object identity attested by the adapter.
    pub root_obj_id: ObjId,
    /// Root display segment name for `walk_observations`.
    pub root_name: String,
    /// Opened regular file identity attested by the adapter.
    pub file_obj_id: ObjId,
    /// No-follow walk observations proving containment.
    pub observations: Vec<WalkStepObservation>,
}

/// Skill-directory-scoped resource read request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillResourceReadRequest {
    /// Trusted library root containing the skill.
    pub root: ScopedSkillRoot,
    /// Verified skill directory path relative to `root`.
    pub skill_dir_rel_path: String,
    /// Verified directory object identity to re-open or retain through the read.
    pub skill_dir_id: ObjId,
    /// Caller-requested resource path relative to the skill directory.
    pub resource_rel_path: String,
}

/// Shared target skill file descriptor for backup and guarded replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFileTarget {
    /// Target scope root ID.
    pub scope_root_id: String,
    /// Target skill ID.
    pub skill_id: String,
    /// Relative path to `SKILL.md`.
    pub target_rel_path: String,
}

/// Paired pre-image and post-image SHA-256 hex digests for guarded file transitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageDigests {
    /// Pre-image SHA-256 hex digest.
    pub pre_image_sha256: String,
    /// Expected post-image SHA-256 hex digest.
    pub post_image_sha256: String,
}

/// Request to persist a durable backup outside cache BEFORE any file replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupCreateRequest {
    /// Target skill file identity.
    pub target: SkillFileTarget,
    /// Exact original bytes to back up.
    pub original_content: String,
    /// Pre-image SHA-256 hex digest.
    pub pre_image_sha256: String,
    /// Expected post-image SHA-256 hex digest.
    pub post_image_sha256: String,
    /// Durable backup category label (`"repair"` or `"setup"`).
    pub backup_dir_label: String,
}

/// Immutable identifier binding an approved repair to one target and exact images.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairPlanId(String);

impl RepairPlanId {
    /// Returns the identifier to present for operator approval.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Checks whether an identifier was supplied.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for RepairPlanId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for RepairPlanId {
    fn from(value: &str) -> Self {
        Self(value.into())
    }
}

/// Guarded conditional file replacement request executed AFTER backup creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedReplaceRequest {
    /// Immutable operator-approved repair plan identifier.
    pub plan_id: RepairPlanId,
    /// Durable backup ID created prior to this replacement.
    pub backup_id: String,
    /// Target skill file identity.
    pub target: SkillFileTarget,
    /// Expected parent directory and pre-image snapshot.
    pub expected_pre: GuardedTargetSnapshot,
    /// Expected parent directory and post-image snapshot (with computed proposed SHA-256).
    pub expected_post: GuardedTargetSnapshot,
    /// Validated surgical replacement text.
    pub proposed_content: String,
}

/// Trusted library filesystem port (strictly read-only outside backup + guarded replace).
pub trait LibraryFsPort {
    /// Scans one configured trusted root yielding raw files and containment observations.
    fn scan_root(&self, root: &ScopedSkillRoot) -> Result<Vec<RawSkillFile>, ApplicationError>;
    /// Scans one configured trusted root yielding both raw skill files and scan-level warnings.
    fn scan_root_with_issues(
        &self,
        root: &ScopedSkillRoot,
    ) -> Result<(Vec<RawSkillFile>, Vec<SkillIssueRecord>), ApplicationError> {
        Ok((self.scan_root(root)?, Vec::new()))
    }
    /// Checks whether a normalized relative path exists strictly inside `root`.
    fn path_exists_in_root(
        &self,
        _root: &ScopedSkillRoot,
        _rel_path: &str,
    ) -> Result<bool, ApplicationError> {
        Ok(false)
    }
    /// Reads a contained file relative to `root` yielding walk observations.
    fn read_contained_file(
        &self,
        root: &ScopedSkillRoot,
        rel_path: &str,
    ) -> Result<ReadFileResult, ApplicationError>;
    /// Reads a resource strictly anchored inside a single skill directory handle.
    fn read_skill_resource_file(
        &self,
        req: &SkillResourceReadRequest,
    ) -> Result<ReadFileResult, ApplicationError>;
    /// Returns the display path of a verified repair target.
    fn canonical_repair_path(
        &self,
        root: &ScopedSkillRoot,
        rel_path: &str,
    ) -> Result<String, ApplicationError> {
        Ok(format!(
            "{}/{rel_path}",
            root.root_path.trim_end_matches(['/', '\\'])
        ))
    }
    /// Probes the current guarded snapshot and platform replacement capability.
    fn probe_target(
        &self,
        scope_root_id: &str,
        skill_id: &str,
        rel_path: &str,
    ) -> Result<(GuardedTargetSnapshot, ReplacementCapability), ApplicationError>;
    /// Computes lowercase SHA-256 hex digest over `bytes`.
    fn sha256_hex(&self, bytes: &[u8]) -> String;
    /// Persists a durable backup outside cache prior to guarded replacement.
    fn create_durable_backup(&self, req: &BackupCreateRequest) -> Result<String, ApplicationError>;
    /// Applies a guarded replacement and verifies post-image under the same guard.
    fn apply_guarded_replacement(
        &self,
        req: &GuardedReplaceRequest,
    ) -> Result<PatchOutcome, ApplicationError>;
    /// Resolves the classified literal operand against the verified workspace using
    /// a contained handle. Returns its canonical path relative to that workspace.
    fn resolve_workspace_operand(
        &self,
        workspace_root: &str,
        literal_operand: &str,
    ) -> Result<Option<String>, ApplicationError>;
    /// Stats a canonical artifact path under the active scoped root only.
    fn stat_skill_artifact(
        &self,
        scope_root_id: &str,
        canonical_path: &str,
    ) -> Result<Option<ArtifactStat>, ApplicationError>;
}

/// Request to extract in memory and run a `--version` smoke check before replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeCheckRequest {
    /// Expected release version.
    pub expected_version: Version,
    /// Compiled release target triple.
    pub target: Target,
    /// Downloaded checksum-verified archive bytes.
    pub archive_bytes: Vec<u8>,
}

/// Request to replace the running executable after checksum and `--version` verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInstallRequest {
    /// Currently running release version.
    pub current_version: Version,
    /// Target release version being installed.
    pub new_version: Version,
    /// Compiled release target triple.
    pub target: Target,
    /// Downloaded archive bytes.
    pub archive_bytes: Vec<u8>,
    /// Verified lowercase SHA-256 hex digest from `SHA256SUMS`.
    pub expected_sha256: String,
    /// Exact version observed during `--version` smoke execution.
    pub smoke_checked_version: Version,
}

/// Operations permitted exclusively while holding the updater lifecycle and file locks.
pub trait UpdateLockedOps {
    /// Loads persisted `update/state.json`.
    fn load_update_state(&mut self) -> Result<UpdateState, ApplicationError>;
    /// Saves persisted `update/state.json`.
    fn save_update_state(&mut self, state: &UpdateState) -> Result<(), ApplicationError>;
    /// Fetches latest stable release version from GitHub Releases.
    fn fetch_latest_release(&mut self) -> Result<Version, ApplicationError>;
    /// Fetches `SHA256SUMS` text for `version`.
    fn fetch_checksums(&mut self, version: &Version) -> Result<String, ApplicationError>;
    /// Fetches the fixed release archive bytes for `(version, target)`.
    fn fetch_archive(
        &mut self,
        version: &Version,
        target: Target,
    ) -> Result<Vec<u8>, ApplicationError>;
    /// Computes lowercase SHA-256 hex digest over `bytes`.
    fn sha256_hex(&self, bytes: &[u8]) -> String;
    /// Extracts executable in memory and runs `--version`, returning the observed version.
    fn smoke_check_archive(&mut self, req: &SmokeCheckRequest)
    -> Result<Version, ApplicationError>;
    /// Atomically replaces the executable after checksum and smoke verification.
    fn replace_verified_binary(
        &mut self,
        req: &UpdateInstallRequest,
    ) -> Result<(), ApplicationError>;
}

/// Self-update port enforcing lock-scoped state/install access and idempotent notice claims.
pub trait UpdatePort {
    /// Currently running semantic version (`0.0.0` for dev builds).
    fn current_version(&self) -> Version;
    /// Current release target if supported.
    fn current_target(&self) -> Option<Target>;
    /// Current executable path used for package-manager ownership checks.
    fn executable_path(&self) -> String;
    /// Runs `op` while holding the exclusive updater lock spanning state load, check, install, and save.
    fn with_update_lock(
        &self,
        op: &mut dyn FnMut(&mut dyn UpdateLockedOps) -> Result<(), ApplicationError>,
    ) -> Result<(), ApplicationError>;
    /// Idempotently claims a pending one-time session-start notice after `SessionStart` commits.
    fn claim_pending_notice(
        &self,
        claim_key: &str,
    ) -> Result<Option<UpdateEvent>, ApplicationError>;
}
