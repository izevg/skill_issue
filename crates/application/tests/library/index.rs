use skill_issue_application::library::{IndexDeps, index_library};

use crate::fixtures::memory_store::MemoryStore;
use crate::fixtures::system_fakes::MemoryFs;
use crate::fixtures::{global_root, make_raw_skill};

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
