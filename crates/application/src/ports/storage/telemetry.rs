/// Redacted runtime observations. Token estimates use UTF-8 bytes divided by four.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeTelemetry {
    CacheLookup { hit: bool },
    DuplicateSuppression { count: u64 },
    ScorerCall { latency_ms: u64, tokens_est: u64 },
    OperationLatency { latency_ms: u64 },
    Abstention { abstained: bool },
    StaticBaseline { tokens_est: u64 },
    Recommendation { tokens_est: u64 },
    LoadedSkill { tokens_est: u64 },
}

/// Summary health report for the durable SQLite store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreHealth {
    /// True when SQLite opened in WAL mode with FTS5 available.
    pub wal_and_fts_ok: bool,
    /// Current catalog revision.
    pub catalog_revision: u64,
    /// Total active indexed skill rows.
    pub indexed_skills: usize,
    /// Total recorded validation issues.
    pub issue_count: usize,
    /// Canonical SHA-256 digest of active compiled overlay aliases.
    pub alias_set_digest: String,
}

/// Error returned by the disposable scorer cache (treated as a cache miss on reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheLookupError {
    /// Short diagnostic message describing cache read/write failure.
    pub detail: String,
}

/// Explicit outcome of a fenced durable mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FenceResult<T> {
    /// Live fence matched and the mutation committed atomically.
    Accepted(T),
    /// Fence check failed (stale owner, epoch, generation, or revision); state untouched.
    StaleFence,
}
