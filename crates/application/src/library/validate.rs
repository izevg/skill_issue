//! Read-only `SKILL.md` validation emitting diagnostics, duplicates, and proposed surgical patches.

use skill_issue_domain::safety::{
    SkillDiagnostic, SkillIssueCode, SkillIssueSeverity, WalkOutcome, parse_and_validate_skill_md,
    walk_observations,
};

use super::{duplicate_indices, duplicate_message};
use crate::ApplicationError;
use crate::ports::{LibraryFsPort, ScopedSkillRoot};

/// Injected ports required for read-only library validation.
pub struct ValidateDeps<'a> {
    /// Strictly read-only library filesystem port.
    pub fs: &'a dyn LibraryFsPort,
}

/// Validation report for a single skill document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSkillEntry {
    /// Scope root identifier.
    pub scope_root_id: String,
    /// Relative path to `SKILL.md`.
    pub rel_path: String,
    /// Resolved stable skill ID.
    pub skill_id: String,
    /// Shadowing priority used for duplicate resolution.
    pub scope_priority: u16,
    /// Emitted validation diagnostics (including scoped ID collisions).
    pub diagnostics: Vec<SkillDiagnostic>,
    /// Optional proposed surgical repair patch (never written by `validate_library`).
    pub proposed_repair: Option<String>,
    /// True when mixed line endings require manual resolution.
    pub manual_resolution_required: bool,
    /// True when eligible for semantic recommendation.
    pub recommendable: bool,
    /// Pre-image SHA-256 digest.
    pub pre_image_sha256: String,
}

/// Aggregate result of validating all configured trusted roots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidateSummary {
    /// Per-skill validation reports.
    pub entries: Vec<ValidatedSkillEntry>,
    /// Number of candidate files skipped due to containment failures.
    pub rejected_paths: usize,
    /// Total diagnostic count across all entries.
    pub total_diagnostics: usize,
}

fn mark_duplicates(entries: &mut [ValidatedSkillEntry]) -> usize {
    let duplicates = duplicate_indices(
        entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                !entry
                    .diagnostics
                    .iter()
                    .any(|d| d.severity == SkillIssueSeverity::Error)
            })
            .map(|(i, entry)| {
                (
                    i,
                    entry.scope_root_id.as_str(),
                    entry.skill_id.as_str(),
                    entry.rel_path.as_str(),
                )
            }),
    );
    for &(loser, winner) in &duplicates {
        let message = duplicate_message(&entries[loser].skill_id, &entries[winner].rel_path);
        entries[loser].recommendable = false;
        entries[loser].diagnostics.push(SkillDiagnostic {
            code: SkillIssueCode::DuplicateSkillId,
            severity: SkillIssueSeverity::Error,
            message,
        });
    }
    duplicates.len()
}

/// Validates all `SKILL.md` files across `roots` strictly read-only, including duplicate detection.
pub fn validate_library(
    deps: &ValidateDeps<'_>,
    roots: &[ScopedSkillRoot],
) -> Result<ValidateSummary, ApplicationError> {
    let mut entries = Vec::new();
    let mut rejected_paths = 0_usize;
    let mut total_diagnostics = 0_usize;
    for root in roots {
        for raw in deps.fs.scan_root(root)? {
            let walk = walk_observations(
                raw.root_obj_id,
                &raw.root_name,
                &raw.rel_path,
                &raw.observations,
            );
            if !matches!(walk, WalkOutcome::Ok { .. }) {
                rejected_paths += 1;
                continue;
            }
            let report = parse_and_validate_skill_md(&raw.content, &raw.dir_slug);
            total_diagnostics += report.diagnostics.len();
            entries.push(ValidatedSkillEntry {
                scope_root_id: root.scope_root_id.clone(),
                rel_path: raw.rel_path,
                skill_id: report.resolved_id,
                scope_priority: root.priority,
                diagnostics: report.diagnostics,
                proposed_repair: report.proposed_repair,
                manual_resolution_required: report.manual_resolution_required,
                recommendable: report.recommendable,
                pre_image_sha256: raw.file_sha256,
            });
        }
    }
    total_diagnostics += mark_duplicates(&mut entries);
    Ok(ValidateSummary {
        entries,
        rejected_paths,
        total_diagnostics,
    })
}
