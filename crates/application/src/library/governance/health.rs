//! Visible-winner facet aggregation and deduplicated health counting for governance audits.

use std::collections::{BTreeMap, BTreeSet};

use skill_issue_domain::governance::{CANONICAL_DOMAINS, OverlayStatus};

use super::audit::{AuditFacetsReport, GovernanceBlocker};
use crate::ports::{IndexedSkillRecord, SkillIssueRecord};

/// Counts distinct healthy and affected skills strictly over the scoped visible winners.
///
/// Excluded invalid files outside `winners` do not penalize the visible-winner ratio, and
/// overlapping warnings, blockers, or quarantines on the same winner are counted once.
pub fn count_winner_health<'a>(
    winners: &'a [IndexedSkillRecord],
    issues: &'a [SkillIssueRecord],
    blockers: &'a [GovernanceBlocker],
) -> (usize, usize) {
    let visible_slots: BTreeSet<(&str, &str)> = winners
        .iter()
        .map(|rec| (rec.key.scope_root_id.as_str(), rec.key.skill_id.as_str()))
        .collect();
    let path_to_slot: BTreeMap<(&str, &str), (&str, &str)> = winners
        .iter()
        .map(|rec| {
            let slot = (rec.key.scope_root_id.as_str(), rec.key.skill_id.as_str());
            (
                (rec.key.scope_root_id.as_str(), rec.rel_path.as_str()),
                slot,
            )
        })
        .collect();
    let mut affected: BTreeSet<(&str, &str)> = winners
        .iter()
        .filter(|rec| rec.governance.overlay_status == OverlayStatus::Quarantined)
        .map(|rec| (rec.key.scope_root_id.as_str(), rec.key.skill_id.as_str()))
        .collect();
    for issue in issues {
        mark_slot(
            &visible_slots,
            &path_to_slot,
            Some(issue.scope_root_id.as_str()),
            issue.skill_id.as_deref(),
            Some(issue.path.as_str()),
            &mut affected,
        );
    }
    for blocker in blockers {
        mark_slot(
            &visible_slots,
            &path_to_slot,
            blocker.scope_root_id.as_deref(),
            blocker.skill_id.as_deref(),
            blocker.path.as_deref(),
            &mut affected,
        );
    }
    let affected_skills = affected.len();
    let healthy_skills = winners.len().saturating_sub(affected_skills);
    (healthy_skills, affected_skills)
}

fn mark_slot<'a>(
    visible_slots: &BTreeSet<(&'a str, &'a str)>,
    path_to_slot: &BTreeMap<(&'a str, &'a str), (&'a str, &'a str)>,
    scope_root_id: Option<&'a str>,
    skill_id: Option<&'a str>,
    path: Option<&'a str>,
    affected: &mut BTreeSet<(&'a str, &'a str)>,
) {
    let Some(root) = scope_root_id else {
        return;
    };
    let winner = match path {
        Some(path) => path_to_slot
            .get(&(root, path))
            .filter(|slot| skill_id.is_none_or(|id| id == slot.1)),
        None => skill_id.and_then(|id| visible_slots.get(&(root, id))),
    };
    if let Some(&slot) = winner {
        affected.insert(slot);
    }
}

pub(super) fn build_facets_report(
    winners: Vec<IndexedSkillRecord>,
    issues: &[SkillIssueRecord],
    blockers: &[GovernanceBlocker],
) -> AuditFacetsReport {
    let (healthy_skills, affected_skills) = count_winner_health(&winners, issues, blockers);
    let mut by_scope_tier = BTreeMap::new();
    let mut by_domain = BTreeMap::new();
    let mut by_role = BTreeMap::new();
    for rec in &winners {
        *by_scope_tier
            .entry(rec.governance.scope_tier.as_str().to_owned())
            .or_insert(0) += 1;
        let domain_key = rec
            .governance
            .domain
            .clone()
            .unwrap_or_else(|| "unassigned".to_owned());
        *by_domain.entry(domain_key).or_insert(0) += 1;
        for role in &rec.governance.roles {
            *by_role.entry(role.clone()).or_insert(0) += 1;
        }
    }
    AuditFacetsReport {
        by_scope_tier,
        by_domain,
        by_role,
        canonical_domains: CANONICAL_DOMAINS
            .iter()
            .map(|&name| name.to_owned())
            .collect(),
        healthy_skills,
        affected_skills,
        skills: winners,
    }
}

#[cfg(test)]
mod tests {
    use skill_issue_domain::{
        governance::{OverlayStatus, ScopeTier},
        safety::{SkillIssueCode, SkillIssueSeverity},
        session::SkillKey,
    };

    use super::*;
    use crate::ports::SkillGovernanceMeta;

    fn winner(id: &str, rel_path: &str, overlay_status: OverlayStatus) -> IndexedSkillRecord {
        IndexedSkillRecord {
            key: SkillKey {
                scope_root_id: "global".into(),
                skill_id: id.into(),
                version_hash: "v1".into(),
            },
            rel_path: rel_path.into(),
            scope_priority: 10,
            name: id.into(),
            description: "Description".into(),
            version: "1.0.0".into(),
            keywords: vec!["kw".into()],
            tags: Vec::new(),
            requires: Vec::new(),
            conflicts_with: Vec::new(),
            workflow_only: false,
            pinned: false,
            muted: false,
            digest: "d1".into(),
            bytes: 32,
            available: true,
            recommendable: true,
            token_estimate: 10,
            resource_count: 0,
            resources: Vec::new(),
            governance: SkillGovernanceMeta {
                scope_tier: ScopeTier::Global,
                overlay_status,
                ..SkillGovernanceMeta::default()
            },
        }
    }

    #[test]
    fn excludes_malformed_files_outside_winners_and_deduplicates_overlaps() {
        // Arrange
        let winners = vec![
            winner("healthy-one", "healthy-one/SKILL.md", OverlayStatus::None),
            winner("dup-blocked", "dup-blocked/SKILL.md", OverlayStatus::None),
            winner(
                "warn-and-quarantined",
                "warn-and-quarantined/SKILL.md",
                OverlayStatus::Quarantined,
            ),
        ];
        let issues = vec![
            SkillIssueRecord {
                scope_root_id: "global".into(),
                path: "healthy-one/SKILL.md".into(),
                skill_id: Some("different-id".into()),
                severity: SkillIssueSeverity::Error,
                code: SkillIssueCode::InvalidFrontmatter,
                message: "malformed".into(),
                pre_image_sha256: String::new(),
            },
            SkillIssueRecord {
                scope_root_id: "global".into(),
                path: "warn-and-quarantined/SKILL.md".into(),
                skill_id: Some("warn-and-quarantined".into()),
                severity: SkillIssueSeverity::Warning,
                code: SkillIssueCode::MissingKeywords,
                message: "missing keywords".into(),
                pre_image_sha256: String::new(),
            },
        ];
        let blockers = vec![
            GovernanceBlocker {
                kind: "invalid_frontmatter".into(),
                scope_root_id: Some("global".into()),
                namespace: None,
                skill_id: Some("dup-blocked".into()),
                path: Some("dup-blocked/SKILL.md".into()),
                code: "INVALID_FRONTMATTER".into(),
                message: "first".into(),
            },
            GovernanceBlocker {
                kind: "quarantined_overlay".into(),
                scope_root_id: Some("global".into()),
                namespace: Some("global".into()),
                skill_id: Some("dup-blocked".into()),
                path: None,
                code: "TEXT_DIGEST_MISMATCH".into(),
                message: "second".into(),
            },
            GovernanceBlocker {
                kind: "invalid_frontmatter".into(),
                scope_root_id: Some("global".into()),
                namespace: None,
                skill_id: None,
                path: Some("broken-excluded/SKILL.md".into()),
                code: "INVALID_FRONTMATTER".into(),
                message: "excluded".into(),
            },
        ];

        // Act
        let (healthy, affected) = count_winner_health(&winners, &issues, &blockers);

        // Assert
        assert_eq!((healthy, affected), (1, 2));
    }
}
