//! Driven Hexagonal port traits and shared transport/storage DTOs.

pub mod scorer;
pub mod storage;
pub mod system;

pub use scorer::{
    ChoiceGroupRequest, DoctorProbeRequest, EndpointPrivacyPolicy, NoulChunkRequest, ProbeMode,
    ScoredCandidateItem, ScorerChunkResult, ScorerWireOutcome, SystemOneEndpointConfig,
    SystemOneScorerPort,
};
pub use storage::{
    CacheLookupError, IndexedSkillRecord, LexicalCandidateHit, LoadedSkillContent, ResourceEntry,
    ScorerCachePort, SkillIssueRecord, StateStorePort, StoreHealth,
};
pub use system::{
    ArtifactStat, ClockPort, ConfigPort, GlobalConfig, LibraryFsPort, RawSkillFile, ReadFileResult,
    RepairApplyRequest, RepairApplyResult, RootKind, ScopedSkillRoot, UpdateInstallRequest,
    UpdatePort,
};
