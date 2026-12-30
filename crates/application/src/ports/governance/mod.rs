//! Governance ports for central alias overlay persistence, replay attestation, and observations.

use skill_issue_domain::governance::{
    AliasOverlayFile, EffectiveEvidenceStatus, LiveSkillDigest, OverlayCompilation, OverlayStatus,
    ScopeTier,
};
use skill_issue_domain::safety::PatchOutcome;

use super::storage::{IndexedSkillRecord, SkillIssueRecord};
use super::system::{ImageDigests, RepairPlanId, ScopedSkillRoot};
use crate::ApplicationError;
use skill_issue_domain::session::ActiveCatalog;

/// Atomic catalog publish bundle (revision + rows + diagnostics + registry update).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPublishRequest {
    pub expected_revision: u64,
    pub records: Vec<IndexedSkillRecord>,
    pub roots: Vec<ScopedSkillRoot>,
    pub catalog: ActiveCatalog,
    pub issues_by_root: Vec<(String, Vec<SkillIssueRecord>)>,
    pub alias_set_digest: String,
    pub overlay: Option<OverlayCompilation>,
}

/// Result of atomic catalog publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogPublishOutcome {
    Published { revision: u64 },
    RevisionConflict,
}

/// Central alias overlay configuration parsed from `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AliasOverlayConfig {
    /// Whether the operator explicitly enabled the central third-party alias overlay.
    pub enabled: bool,
    /// Unresolved file name beside `config.toml`. Disabled reads never access this target.
    pub file: Option<String>,
}

/// Governance metadata projected onto each indexed skill record (strictly non-evicting).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillGovernanceMeta {
    /// `sha256:...` over `SKILL.md` UTF-8 bytes only (distinct from resource-including fingerprint).
    pub text_digest: String,
    /// Multi-valued advisory roles (never alter `workflow_only` or Stage 1 eligibility).
    pub roles: Vec<String>,
    /// Optional open-vocabulary advisory domain.
    pub domain: Option<String>,
    /// Computed scope tier derived from `scope_kind`.
    pub scope_tier: ScopeTier,
    /// Active non-quarantined third-party aliases compiled into FTS5 `keywords`.
    pub effective_aliases: Vec<String>,
    /// Projection of overlay binding state (`none` | `active` | `quarantined`).
    pub overlay_status: OverlayStatus,
    /// Evaluated approval evidence tier when an overlay binding is active.
    pub evidence_status: Option<EffectiveEvidenceStatus>,
}

impl Default for SkillGovernanceMeta {
    fn default() -> Self {
        Self {
            text_digest: String::new(),
            roles: Vec::new(),
            domain: None,
            scope_tier: ScopeTier::Global,
            effective_aliases: Vec::new(),
            overlay_status: OverlayStatus::None,
            evidence_status: None,
        }
    }
}

/// Snapshot of the central alias overlay file read for planning or compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOverlaySnapshot {
    /// True when the overlay file already exists on disk.
    pub exists: bool,
    /// Raw UTF-8 TOML contents (empty when absent).
    pub raw_content: String,
    /// Lowercase SHA-256 hex digest of `raw_content`.
    pub sha256: String,
    /// Parsed overlay structure (empty v1 default when absent).
    pub parsed: AliasOverlayFile,
}

/// Request to persist a durable overlay backup outside disposable cache before mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayBackupRequest {
    /// True when the overlay file existed on disk prior to replacement.
    pub existed: bool,
    /// A rollback may delete the file instead of writing an empty document.
    pub post_exists: bool,
    /// Exact original bytes prior to replacement (empty when absent or empty file).
    pub original_content: String,
    /// Pre-image and expected post-image SHA-256 digests.
    pub digests: ImageDigests,
}

impl StoredOverlaySnapshot {
    /// Bind a durable recovery image to the exact transition the operator approved.
    pub fn backup_for(
        self,
        digests: ImageDigests,
        post_exists: bool,
    ) -> Result<OverlayBackupRequest, ApplicationError> {
        if self.sha256 != digests.pre_image_sha256 {
            return Err(ApplicationError::PreImageMismatch(
                "Overlay changed before backup".into(),
            ));
        }
        Ok(OverlayBackupRequest {
            existed: self.exists,
            original_content: self.raw_content,
            digests,
            post_exists,
        })
    }
}

/// Guarded atomic replacement request for the central alias overlay file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayReplaceRequest {
    /// Immutable operator-approved plan identifier.
    pub plan_id: RepairPlanId,
    /// Durable backup identifier created outside cache prior to replacement.
    pub backup_id: String,
    /// Expected pre-image and post-image SHA-256 digests.
    pub digests: ImageDigests,
    /// Validated canonical TOML document bytes to write.
    pub proposed_content: String,
}

/// Result of inspecting or executing a durable overlay rollback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayRollbackResult {
    /// True only when confirmed and restored on disk.
    pub applied: bool,
    /// Whether the selected original file exists after restoration.
    pub restored_exists: bool,
    /// Matched backup identifier.
    pub backup_id: String,
    /// Live pre-rollback and restored post-rollback SHA-256 digests.
    pub digests: ImageDigests,
}

impl OverlayRollbackResult {
    /// Verify the exact restored image before publication.
    pub fn verify_restored(&self, image: &StoredOverlaySnapshot) -> Result<(), ApplicationError> {
        if image.exists != self.restored_exists || image.sha256 != self.digests.post_image_sha256 {
            return Err(ApplicationError::PostImageMismatch(self.backup_id.clone()));
        }
        Ok(())
    }
}

/// Independently established local replay attestation persisted in durable state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalReplayAttestation {
    /// `sha256:...` digest of the live skill corpus at replay time.
    pub corpus_digest: String,
    /// `sha256:...` digest of Stage 1 rules at replay time.
    pub rules_digest: String,
    /// `sha256:...` digest of the active alias set at replay time.
    pub alias_digest: String,
    /// `sha256:...` digest of the evaluated local replay test set.
    pub test_set_digest: String,
    /// Unix millisecond timestamp when the passing local replay completed.
    pub attested_at_ms: u64,
}

impl LocalReplayAttestation {
    /// Expose the independently exercised cases only for the matching catalog and rules.
    pub(crate) fn test_set_for(&self, corpus: &str, rules: &str) -> Option<String> {
        (self.corpus_digest == corpus && self.rules_digest == rules)
            .then(|| self.test_set_digest.clone())
    }
}

/// Advisory-only session denominator summary grouped by scope, harness, capability, and generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GovernanceScopeObservation {
    /// Canonical project root for this bucket.
    pub project_root: String,
    /// Canonical harness identifier.
    pub harness_id: String,
    /// Observed delivery capability (`mcp`, `native_read`, `cli`, `mixed`, `push_only`).
    pub capability: String,
    /// Session context generation for this bucket.
    pub context_generation: u64,
    /// Count of distinct sessions in this scope/harness/capability/generation bucket.
    pub session_count: usize,
    /// Distribution of bindings for this bucket.
    pub bindings: BindingCounts,
    /// Total explicit operator skill pins across those sessions.
    pub pinned_count: usize,
    /// Total explicit operator skill mutes across those sessions.
    pub muted_count: usize,
}

/// Counts grouped by observable delivery state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindingCounts {
    /// Total bindings currently in `delivered` state.
    pub delivered: usize,
    /// Total bindings currently in `recommended` state.
    pub recommended: usize,
    /// Total bindings currently in `unknown` state.
    pub unknown: usize,
}

/// Single-revision atomic read snapshot used by offline governance audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GovernanceAuditSnapshot {
    /// Published catalog revision for every row in this snapshot.
    pub catalog_revision: u64,
    /// Published `alias_set_digest` recorded at `catalog_revision`.
    pub alias_set_digest: String,
    /// Decisions committed in the same transaction as the aliases in FTS5.
    pub overlay: Option<OverlayCompilation>,
    /// Active visible winners strictly for the requested project scope.
    pub visible_winners: Vec<IndexedSkillRecord>,
    /// All active indexed skills across all trusted roots (for full-population overlay compilation).
    pub all_active_skills: Vec<LiveSkillDigest>,
    /// All registered trusted roots (for full-population namespace uniqueness checks).
    pub all_roots: Vec<ScopedSkillRoot>,
    /// All persisted library diagnostics at this revision.
    pub issues: Vec<SkillIssueRecord>,
    /// Advisory session observation buckets for the requested project scope.
    pub observations: Vec<GovernanceScopeObservation>,
    /// Independently established live local replay attestation, if any.
    pub replay_attestation: Option<LocalReplayAttestation>,
}

/// Guarded persistence port for the central third-party alias overlay file beside `config.toml`.
pub trait AliasOverlayStorePort {
    /// Canonical display path to the central overlay file.
    fn overlay_path(&self) -> &str;
    /// Reads and parses the live overlay file (empty v1 default if absent).
    fn read_overlay(&self) -> Result<StoredOverlaySnapshot, ApplicationError>;
    /// Parses an untrusted external overlay document (TOML or JSON) without writing to disk.
    fn parse_untrusted_overlay(&self, raw: &str) -> Result<AliasOverlayFile, ApplicationError>;
    /// Renders an `AliasOverlayFile` into deterministic canonical TOML bytes.
    fn render_overlay(&self, file: &AliasOverlayFile) -> Result<String, ApplicationError>;
    /// Computes lowercase SHA-256 hex digest over `bytes`.
    fn sha256_hex(&self, bytes: &[u8]) -> String;
    /// Persists a durable backup outside cache before modifying the overlay file.
    fn create_backup(&self, req: &OverlayBackupRequest) -> Result<String, ApplicationError>;
    /// Atomically replaces the overlay file only when live pre-image matches `expected_pre_sha256`.
    fn apply_replacement(
        &self,
        req: &OverlayReplaceRequest,
    ) -> Result<PatchOutcome, ApplicationError>;
    /// Inspects or executes rollback of the central overlay file from a durable backup.
    fn rollback(
        &self,
        backup_id: Option<&str>,
        confirm: bool,
    ) -> Result<Option<OverlayRollbackResult>, ApplicationError>;
}

pub(super) fn default_audit_snapshot<S: super::storage::StateStorePort + ?Sized>(
    store: &S,
    project_root: &str,
) -> Result<GovernanceAuditSnapshot, ApplicationError> {
    let health = store.health_check()?;
    let visible_winners = store.list_visible_winners(project_root)?;
    let all_active_skills = visible_winners
        .iter()
        .map(|rec| LiveSkillDigest {
            scope_root_id: rec.key.scope_root_id.clone(),
            skill_id: rec.key.skill_id.clone(),
            text_digest: rec.digest.clone(),
        })
        .collect();
    Ok(GovernanceAuditSnapshot {
        catalog_revision: health.catalog_revision,
        alias_set_digest: health.alias_set_digest,
        overlay: None,
        visible_winners,
        all_active_skills,
        all_roots: store.list_skill_roots()?,
        issues: store.list_skill_issues(None)?,
        observations: store.load_governance_observations(Some(project_root))?,
        replay_attestation: store.load_local_replay_attestation()?,
    })
}
