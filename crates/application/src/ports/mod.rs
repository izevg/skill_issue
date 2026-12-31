//! Driven Hexagonal port traits and shared transport/storage DTOs.

pub mod governance;
pub mod lexical;
pub mod scorer;
pub mod storage;
pub mod system;

pub use governance::{
    AliasOverlayConfig, AliasOverlayStorePort, GovernanceAuditSnapshot, GovernanceScopeObservation,
    LocalReplayAttestation, OverlayBackupRequest, OverlayReplaceRequest, OverlayRollbackResult,
    SkillGovernanceMeta, StoredOverlaySnapshot,
};
pub use lexical::LexicalAnalyzerPort;

pub use scorer::{
    ChoiceGroupRequest, DoctorProbeRequest, EndpointPrivacyPolicy, NoulChunkRequest, ProbeMode,
    ScoredCandidateItem, ScorerChunkResult, ScorerPhaseDriver, ScorerPost, ScorerWireOutcome,
    SecretApiKey, SystemOneEndpointConfig, SystemOneScorerPort, TransportDenial,
    drive_serial_phase,
};
pub use storage::{
    BindingSnapshot, BreakerFence, BreakerFinalizeRequest, CacheLookupError, CatalogPublishOutcome,
    CatalogPublishRequest, ClaimProbeRequest, ClaimPromptOwnerRequest, ClaimedProbe,
    DebitSessionFence, DebounceMark, DualLexicalQuery, FenceResult, IndexedSkillRecord,
    LexicalCandidateHit, LifecycleCommitOutcome, LifecycleTransition, LoadStageCommit,
    LoadStageOutcome, LoadTerminalCommit, LoadedSkillContent, NativeReadCommit, PermitAdmission,
    PostDebitRequest, PromptOwnerOutcome, PromptReservationOutcome, ReservePromptRequest,
    ResourceEntry, RetrievalSkill, RuntimeTelemetry, ScoredTurnCommit, ScorerCachePort,
    SemanticAnchor, SemanticControls, SessionEventMeta, SessionSnapshot, SkillIssueRecord,
    SkippedTurnCommit, StateStorePort, StoreHealth,
};
pub use system::{
    ArtifactStat, BackupCreateRequest, ClockPort, ConfigPort, GlobalConfig, GuardedReplaceRequest,
    ImageDigests, LibraryFsPort, RawSkillFile, ReadFileResult, RepairPlanId, RootKind,
    ScopedSkillRoot, SkillFileTarget, SkillResourceReadRequest, SmokeCheckRequest,
    UpdateInstallRequest, UpdateLockedOps, UpdatePort,
};
