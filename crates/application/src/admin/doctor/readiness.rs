use std::collections::BTreeMap;

use skill_issue_domain::{governor::InvocationConfig, safety::SkillIssueCode};

use crate::{ApplicationError, ports::StateStorePort};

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
    /// Scoped duplicate skill identifier diagnostics persisted in `skill_issues`.
    pub duplicate_skill_ids: Vec<DuplicateSkillDiagnostic>,
}

/// Scoped duplicate skill identifier diagnostic surfaced by read-only Doctor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateSkillDiagnostic {
    /// Stable canonical wire code (`"DUPLICATE_SKILL_ID"`).
    pub code: &'static str,
    /// Scope root where the collision occurred.
    pub scope_root_id: String,
    /// Conflicting resolved skill identifier.
    pub skill_id: String,
    /// Sorted conflicting relative paths inside the scope root.
    pub paths: Vec<String>,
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

/// Warnings derived from the global root check, duplicate skill IDs, and harness detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorReadinessWarning {
    MissingGlobalRoot,
    DivergentSkillRoot,
    DuplicateSkillId,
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
        if !self.duplicate_skill_ids.is_empty() {
            self.readiness_warnings
                .push(DoctorReadinessWarning::DuplicateSkillId);
            self.remediation_hints.push(
                "Resolve duplicate skill IDs within the same scope root and re-run skill-issue index refresh."
                    .into(),
            );
        }
        self.remediation_hints.sort_unstable();
        self.remediation_hints.dedup();
        self.harnesses = harnesses;
    }
}

pub(super) fn collect_duplicate_skill_ids(
    store: &dyn StateStorePort,
    project_root: &str,
) -> Result<Vec<DuplicateSkillDiagnostic>, ApplicationError> {
    let mut grouped: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for issue in store.list_skill_issues(None)? {
        if issue.code != SkillIssueCode::DuplicateSkillId {
            continue;
        }
        let Some(skill_id) = issue.skill_id else {
            continue;
        };
        let entry = grouped
            .entry((issue.scope_root_id.clone(), skill_id.clone()))
            .or_default();
        entry.push(issue.path);
        if let Some((_, winner)) = issue.message.split_once(" shadowed by ") {
            entry.push(winner.to_owned());
        } else if let Some(active) = store.load_skill_record(project_root, &skill_id)?
            && active.key.scope_root_id == issue.scope_root_id
        {
            entry.push(active.rel_path);
        }
    }
    Ok(grouped
        .into_iter()
        .map(|((scope_root_id, skill_id), mut paths)| {
            paths.sort_unstable();
            paths.dedup();
            DuplicateSkillDiagnostic {
                code: SkillIssueCode::DuplicateSkillId.wire_code(),
                scope_root_id,
                skill_id,
                paths,
            }
        })
        .collect())
}
