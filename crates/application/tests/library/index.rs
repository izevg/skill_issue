use std::collections::BTreeMap;

use skill_issue_application::library::{IndexDeps, ValidateDeps, index_library, validate_library};
use skill_issue_application::ports::{RootKind, ScopedSkillRoot};
use skill_issue_domain::governance::canonical_alias_set_payload;

use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::system_fakes::MemoryFs;
use crate::fixtures::{global_root, make_raw_skill, make_raw_skill_at};

fn index_fs() -> MemoryFs {
    let fs = MemoryFs::default();
    fs.set_digest(
        canonical_alias_set_payload(&BTreeMap::new()),
        "0".repeat(64),
    );
    fs
}

#[test]
fn project_override_retains_the_global_fallback_for_other_projects() -> Result<(), String> {
    let store = MemoryStore::publisher();
    let fs = index_fs();
    let project = ScopedSkillRoot {
        scope_root_id: "project:one".into(),
        scope_kind: RootKind::Project,
        project_key: Some("/one".into()),
        root_path: "/trusted/project-one".into(),
        priority: 100,
        portable_namespace: None,
    };
    let body = "---\nname: duplicate\ndescription: scope\n---\nBody\n";
    let global = make_raw_skill_at("shared", "duplicate", body, 10);
    let local = skill_issue_application::ports::RawSkillFile {
        root_id: project.scope_root_id.clone(),
        ..make_raw_skill_at("override", "duplicate", body, 11)
    };
    fs.scanned.borrow_mut().extend([global, local]);
    let deps = IndexDeps {
        store: &store,
        fs: &fs,
    };

    let summary = index_library(&deps, &[project, global_root()]).map_err(|err| err.to_string())?;
    let published: Vec<(String, String)> = store.publish_calls.borrow()[0]
        .records
        .iter()
        .map(|row| (row.key.scope_root_id.clone(), row.rel_path.clone()))
        .collect();

    assert_eq!(summary.indexed_skills, 2);
    assert_eq!(
        published,
        vec![
            ("project:one".into(), "skills/override/SKILL.md".into()),
            ("global".into(), "skills/shared/SKILL.md".into()),
        ]
    );
    Ok(())
}

#[test]
fn index_and_validate_report_the_same_final_same_root_winner() -> Result<(), String> {
    use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};

    let store = MemoryStore::publisher();
    let fs = index_fs();
    let body = "---\nname: duplicate\ndescription: valid\n---\nBody\n";
    fs.scanned.borrow_mut().extend([
        make_raw_skill_at("c", "duplicate", body, 12),
        make_raw_skill_at("b", "duplicate", body, 11),
        make_raw_skill_at("a", "duplicate", body, 10),
        make_raw_skill_at("0-invalid", "duplicate", "---\nname: [invalid\n---\n", 13),
    ]);
    let roots = [global_root()];
    let deps = IndexDeps {
        store: &store,
        fs: &fs,
    };

    index_library(&deps, &roots).map_err(|err| err.to_string())?;
    let validation =
        validate_library(&ValidateDeps { fs: &fs }, &roots).map_err(|err| err.to_string())?;

    let stored: Vec<_> = store.publish_calls.borrow()[0]
        .issues_by_root
        .iter()
        .flat_map(|(_, issues)| issues)
        .filter(|issue| {
            issue.code == SkillIssueCode::DuplicateSkillId
                && issue.severity == SkillIssueSeverity::Error
        })
        .map(|issue| issue.message.clone())
        .collect();
    let reported: Vec<_> = validation
        .entries
        .iter()
        .flat_map(|entry| &entry.diagnostics)
        .filter(|issue| {
            issue.code == SkillIssueCode::DuplicateSkillId
                && issue.severity == SkillIssueSeverity::Error
        })
        .map(|issue| issue.message.clone())
        .collect();
    assert_eq!(
        stored,
        vec!["duplicate skill_id 'duplicate' shadowed by skills/a/SKILL.md"; 2]
    );
    assert_eq!(reported, stored);
    Ok(())
}

#[test]
fn index_library_commits_valid_skills_and_advances_revision() -> Result<(), String> {
    let store = MemoryStore::publisher();
    let fs = index_fs();
    fs.scanned.borrow_mut().push(make_raw_skill(
        "rust-core",
        "---\nname: rust-core\ndescription: Rust engineering\n---\nBody\n",
        10,
    ));
    let deps = IndexDeps {
        store: &store,
        fs: &fs,
    };

    let summary = index_library(&deps, &[global_root()]).map_err(|e| e.to_string())?;

    assert_eq!(summary.catalog_revision, 1);
    assert_eq!(summary.indexed_skills, 1);
    assert_eq!(summary.rejected_paths, 0);
    Ok(())
}

#[test]
fn index_counts_rejected_candidates_without_publishing_them() -> Result<(), String> {
    // Arrange
    let store = MemoryStore::publisher();
    let fs = index_fs();
    let mut rejected = make_raw_skill(
        "rejected",
        "---\nname: rejected\ndescription: Example\n---\n",
        10,
    );
    rejected.observations.clear();
    fs.scanned.borrow_mut().push(rejected);

    // Act
    let summary = index_library(
        &IndexDeps {
            store: &store,
            fs: &fs,
        },
        &[global_root()],
    )
    .map_err(|error| error.to_string())?;

    // Assert
    assert_eq!(summary.indexed_skills, 0);
    assert_eq!(summary.rejected_paths, 1);
    Ok(())
}

#[test]
fn index_marks_only_workflow_tagged_records_as_workflow_only() -> Result<(), String> {
    // Arrange
    let store = MemoryStore::publisher();
    let fs = index_fs();
    fs.scanned.borrow_mut().extend([
        make_raw_skill(
            "guide",
            "---\nname: guide\ndescription: Example\ntags: [reference]\n---\n",
            10,
        ),
        make_raw_skill(
            "process",
            "---\nname: process\ndescription: Example\ntags: [workflow]\n---\n",
            11,
        ),
    ]);

    // Act
    index_library(
        &IndexDeps {
            store: &store,
            fs: &fs,
        },
        &[global_root()],
    )
    .map_err(|error| error.to_string())?;
    let calls = store.publish_calls.borrow();
    let flags: Vec<_> = calls[0]
        .records
        .iter()
        .map(|row| (row.key.skill_id.as_str(), row.workflow_only))
        .collect();

    // Assert
    assert_eq!(flags, [("guide", false), ("process", true)]);
    Ok(())
}

#[test]
fn index_resolves_duplicate_skill_ids_deterministically_with_diagnostic() -> Result<(), String> {
    let store = MemoryStore::publisher();
    let fs = index_fs();
    let first = make_raw_skill_at(
        "b-dup",
        "dup-skill",
        "---\nname: dup-skill\ndescription: First copy\n---\nBody A\n",
        10,
    );
    let second = make_raw_skill_at(
        "a-dup",
        "dup-skill",
        "---\nname: dup-skill\ndescription: Second copy\n---\nBody B\n",
        11,
    );
    fs.scanned.borrow_mut().push(first);
    fs.scanned.borrow_mut().push(second);
    let deps = IndexDeps {
        store: &store,
        fs: &fs,
    };

    let summary = index_library(&deps, &[global_root()]).map_err(|e| e.to_string())?;

    assert_eq!(summary.indexed_skills, 1);
    assert!(summary.issue_count >= 1);
    let calls = store.publish_calls.borrow();
    let has_dup = calls[0].issues_by_root.iter().any(|(_, list)| {
        list.iter().any(|i| {
            i.code == skill_issue_domain::safety::SkillIssueCode::DuplicateSkillId
                && i.severity == skill_issue_domain::safety::SkillIssueSeverity::Error
        })
    });
    assert!(has_dup);
    let winner = &calls[0].records;
    assert_eq!(winner.len(), 1);
    assert_eq!(winner[0].rel_path, "skills/a-dup/SKILL.md");
    Ok(())
}
