use skill_issue_application::library::{ValidateDeps, validate_library};
use skill_issue_domain::safety::{SkillIssueCode, SkillIssueSeverity};

use crate::fixtures::system_fakes::MemoryFs;
use crate::fixtures::{global_root, make_raw_skill, make_raw_skill_at};

#[test]
fn validate_library_emits_proposed_repair_without_writing() -> Result<(), String> {
    let fs = MemoryFs::default();
    fs.scanned
        .borrow_mut()
        .push(make_raw_skill("missing-fm", "# Plain body\n", 20));
    let deps = ValidateDeps { fs: &fs };

    let summary = validate_library(&deps, &[global_root()]).map_err(|e| e.to_string())?;

    assert_eq!(summary.entries.len(), 1);
    assert!(summary.entries[0].proposed_repair.is_some());
    assert!(fs.events.borrow().is_empty());
    Ok(())
}

#[test]
fn validate_reports_duplicate_skill_id_shadowing() -> Result<(), String> {
    let fs = MemoryFs::default();
    let a = make_raw_skill_at(
        "a",
        "dup-val",
        "---\nname: dup-val\ndescription: Alpha\n---\nBody\n",
        21,
    );
    let b = make_raw_skill_at(
        "b",
        "dup-val",
        "---\nname: dup-val\ndescription: Beta\n---\nBody\n",
        22,
    );
    fs.scanned.borrow_mut().push(a);
    fs.scanned.borrow_mut().push(b);
    let deps = ValidateDeps { fs: &fs };

    let summary = validate_library(&deps, &[global_root()]).map_err(|e| e.to_string())?;

    assert!(summary.entries.iter().any(|e| {
        e.diagnostics.iter().any(|i| {
            i.code == SkillIssueCode::DuplicateSkillId && i.severity == SkillIssueSeverity::Error
        })
    }));
    assert!(fs.events.borrow().is_empty());
    Ok(())
}

#[test]
fn validation_resolves_contained_neighbor_file_and_directory_links() -> Result<(), String> {
    // Arrange
    let fs = MemoryFs::default();
    let consumer = make_raw_skill(
        "consumer",
        concat!(
            "---\nname: consumer\ndescription: Sample\nkeywords: [example]\n---\n",
            "[Guide](../provider/guide.md) [Dir](../provider/) [Wrong kind](../provider/guide.md/) ",
            "[Missing](../provider/missing.md) [Escaped](../blocked/SKILL.md)\n",
        ),
        10,
    );
    let mut provider = make_raw_skill(
        "provider",
        "---\nname: provider\ndescription: Sample\nkeywords: [example]\n---\n",
        11,
    );
    provider
        .resources
        .push(skill_issue_application::ports::ResourceEntry {
            rel_path: "guide.md".into(),
            kind: "reference".into(),
            bytes: 32,
            sha256: "resource-digest".into(),
        });
    let mut blocked = make_raw_skill(
        "blocked",
        "---\nname: blocked\ndescription: Sample\n---\n",
        12,
    );
    blocked.observations.clear();
    fs.scanned
        .borrow_mut()
        .extend([consumer, provider, blocked]);

    // Act
    let summary = validate_library(&ValidateDeps { fs: &fs }, &[global_root()])
        .map_err(|error| error.to_string())?;
    let diagnostics: Vec<_> = summary.entries[0]
        .diagnostics
        .iter()
        .map(|item| item.message.as_str())
        .collect();

    // Assert
    assert_eq!(summary.rejected_paths, 1);
    assert_eq!(summary.total_diagnostics, 3);
    assert_eq!(
        diagnostics,
        [
            "referenced resource '../provider/guide.md/' does not exist",
            "referenced resource '../provider/missing.md' does not exist",
            "referenced resource '../blocked/SKILL.md' does not exist",
        ]
    );
    Ok(())
}
