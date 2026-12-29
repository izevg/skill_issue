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
