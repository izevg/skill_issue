//! Explicitly hide native leaf skills and restore them from the durable setup journal.

mod restore;

use std::path::Path;

use crate::io::plan::{Change, Operation, Plan};
use crate::io::storage::{Snapshot, canonical_target};
use crate::io::{ApplyGuard, Env, Scope, apply_for, native_leaf_files, native_roots};
use crate::{HarnessId, Result, SetupError};

pub use restore::restore_library_isolate;

const HIDDEN_LEAF: &str = ".skill-issue-isolated-SKILL.md";

pub fn plan_library_isolate(
    env: &Env,
    project: &Path,
    harness: HarnessId,
    scope: Scope,
) -> Result<Plan> {
    let data_dir = env.data_dir.clone().ok_or(SetupError::NoDataDir)?;
    let mut changes = Vec::new();
    for root in native_roots(env, project, harness, scope)? {
        for leaf in native_leaf_files(env, &root)? {
            if changes.iter().any(|edit: &Change| edit.path() == leaf) {
                continue;
            }
            changes.extend(isolate_leaf(&leaf)?);
        }
    }
    let selection = format!("{}:{}", harness.as_str(), scope.as_str());
    Plan::build(
        Operation::LibraryIsolate,
        selection,
        changes,
        Some(data_dir),
    )
}

pub fn apply_library_isolate(plan: &Plan, guard: ApplyGuard<'_>) -> Result<()> {
    apply_for(plan, guard, Operation::LibraryIsolate)
}

fn isolate_leaf(leaf: &Path) -> Result<Vec<Change>> {
    let leaf = canonical_target(leaf)?;
    let hidden = leaf.with_file_name(HIDDEN_LEAF);
    let destination = Snapshot::read(&hidden)?;
    if destination.bytes.is_some() {
        return Err(SetupError::Conflict(hidden));
    }
    let original = Snapshot::read(&leaf)?;
    let bytes = original.bytes.clone().ok_or_else(|| SetupError::PreImage {
        path: leaf.clone(),
        expected: "existing SKILL.md".into(),
        actual: "absent".into(),
    })?;
    let mut changes = Vec::new();
    changes.extend(Change::new(hidden, destination, Some(bytes), false)?);
    changes.extend(Change::new(leaf, original, None, false)?);
    Ok(changes)
}
