use skill_issue_application::library::{IndexDeps, index_library};

use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::system_fakes::MemoryFs;
use crate::fixtures::{global_root, make_raw_skill, make_raw_skill_at};

#[test]
fn index_library_commits_valid_skills_and_advances_revision() -> Result<(), String> {
    let store = MemoryStore::default();
    let fs = MemoryFs::default();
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
fn index_resolves_duplicate_skill_ids_deterministically_with_diagnostic() -> Result<(), String> {
    let store = MemoryStore::default();
    let fs = MemoryFs::default();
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
    let has_dup = store.issues.borrow().values().any(|list| {
        list.iter()
            .any(|i| i.code == skill_issue_domain::safety::SkillIssueCode::DuplicateKey)
    });
    assert!(has_dup);
    let winner = store.skills.borrow();
    assert_eq!(winner.len(), 1);
    assert_eq!(winner[0].rel_path, "skills/a-dup/SKILL.md");
    Ok(())
}
