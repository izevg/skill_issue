use skill_issue_application::library::{ValidateDeps, validate_library};

use crate::fixtures::system_fakes::MemoryFs;
use crate::fixtures::{global_root, make_raw_skill};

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
    assert!(fs.repair_calls.borrow().is_empty());
    Ok(())
}
