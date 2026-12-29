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
