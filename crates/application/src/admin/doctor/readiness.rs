use skill_issue_domain::governor::InvocationConfig;

use super::ProbeStatus;

/// Structured report emitted by `run_doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// Central user config path (`~/.config/skill-issue/config.toml`).
    pub config_path: String,
    /// Effective model pin validated at startup.
    pub model_pin: String,
    /// Canonical `/v1/systemone` request URL.
    pub request_url: String,
    /// Effective invocation governor limits for the active scope.
    pub effective_invocation: InvocationConfig,
    /// True when SQLite WAL and FTS5 are healthy.
    pub store_healthy: bool,
    /// Total active indexed skills.
    pub indexed_skills: usize,
    /// Total validation diagnostics recorded.
    pub issue_count: usize,
    /// Synthetic probe status.
    pub probe_status: ProbeStatus,
    /// Physical POST count spent by `doctor` (strictly 0 or 1).
    pub posts_sent: u32,
    /// Whether the unified global skill directory exists.
    pub global_root_present: bool,
    /// Per-harness readiness observations supplied by the composition root.
    pub harnesses: Vec<HarnessReadinessRecord>,
    /// Sorted, distinct divergent native skill roots.
    pub divergent_skill_roots: Vec<String>,
    /// Sorted, distinct operator actions.
    pub remediation_hints: Vec<String>,
    /// Structured readiness warnings.
    pub readiness_warnings: Vec<DoctorReadinessWarning>,
}

/// Read-only installation and discovery details for a harness and scope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessReadinessRecord {
    pub harness_id: String,
    pub detected: bool,
    pub installed: bool,
    pub scope: String,
    pub divergent_skill_roots: Vec<String>,
    pub remediation_hint: Option<String>,
}

/// Warnings derived from the global root check and harness detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorReadinessWarning {
    MissingGlobalRoot,
    DivergentSkillRoot,
}

impl DoctorReport {
    /// Attaches read-only harness detection results to the report, including after a probe failure.
    pub fn set_harness_readiness(&mut self, harnesses: Vec<HarnessReadinessRecord>) {
        self.divergent_skill_roots = harnesses
            .iter()
            .flat_map(|record| record.divergent_skill_roots.iter().cloned())
            .collect();
        self.divergent_skill_roots.sort_unstable();
        self.divergent_skill_roots.dedup();
        self.remediation_hints = harnesses
            .iter()
            .filter_map(|record| record.remediation_hint.clone())
            .collect();
        self.readiness_warnings.clear();
        if !self.global_root_present {
            self.readiness_warnings
                .push(DoctorReadinessWarning::MissingGlobalRoot);
            self.remediation_hints
                .push("Create ~/.agents as the unified global skill root.".into());
        }
        if !self.divergent_skill_roots.is_empty() {
            self.readiness_warnings
                .push(DoctorReadinessWarning::DivergentSkillRoot);
        }
        self.remediation_hints.sort_unstable();
        self.remediation_hints.dedup();
        self.harnesses = harnesses;
    }
}
