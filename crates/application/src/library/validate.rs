//! Read-only `SKILL.md` validation emitting diagnostics, duplicates, and proposed surgical patches.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use skill_issue_domain::safety::{
    SkillDiagnostic, SkillIssueCode, SkillIssueSeverity, WalkOutcome, parse_and_validate_skill_md,
    walk_observations,
};

use super::compare_shadowing;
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
    /// Emitted validation diagnostics (including duplicate shadowing warnings).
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
    let mut winner_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut added = 0_usize;
    for idx in 0..entries.len() {
        let skill_id = entries[idx].skill_id.clone();
        let Some(&prev_idx) = winner_idx.get(&skill_id) else {
            winner_idx.insert(skill_id, idx);
            continue;
        };
        let cmp = compare_shadowing(
            entries[idx].scope_priority,
            &entries[idx].scope_root_id,
            &entries[idx].rel_path,
            entries[prev_idx].scope_priority,
            &entries[prev_idx].scope_root_id,
            &entries[prev_idx].rel_path,
        );
        let (win_i, lose_i) = if cmp == Ordering::Less {
            winner_idx.insert(skill_id.clone(), idx);
            (idx, prev_idx)
        } else {
            (prev_idx, idx)
        };
        let win_path = entries[win_i].rel_path.clone();
        entries[lose_i].diagnostics.push(SkillDiagnostic {
            code: SkillIssueCode::DuplicateKey,
            severity: SkillIssueSeverity::Warning,
            message: format!("duplicate skill_id '{skill_id}' shadowed by {win_path}"),
        });
        added += 1;
    }
    added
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
