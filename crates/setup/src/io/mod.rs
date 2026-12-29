mod detect;
mod env;
mod paths;
pub(crate) mod plan;
pub(crate) mod storage;

use std::path::{Path, PathBuf};

use self::paths::{Contents, TargetFile};
use self::plan::provenance::Provenance;
use self::storage::{Snapshot, canonical_target};
use crate::merge::{Edit, Format, parse_json};
use crate::{HarnessId, Program, Result, SetupError};

pub use self::detect::{DIVERGENT_SKILL_ROOT, DetectedFile, Detection, detect};
pub(crate) use self::detect::{canonical_skill_library, native_leaf_files};
pub use self::env::{Env, Scope};
pub use self::plan::{ApplyGuard, Change, Operation, Plan};
pub(crate) use paths::native_roots;

#[derive(Clone, Copy)]
enum Intent<'a> {
    Install(&'a Program),
    Remove { force: bool },
}

pub fn plan_setup(
    env: &Env,
    project: &Path,
    id: HarnessId,
    scope: Scope,
    program: &Program,
) -> Result<Plan> {
    plan(env, project, id, scope, Intent::Install(program))
}

pub fn plan_uninstall(
    env: &Env,
    project: &Path,
    id: HarnessId,
    scope: Scope,
    force: bool,
) -> Result<Plan> {
    plan(env, project, id, scope, Intent::Remove { force })
}

pub fn apply_setup(plan: &Plan, guard: ApplyGuard<'_>) -> Result<()> {
    apply_for(plan, guard, Operation::Setup)
}

pub fn apply_uninstall(plan: &Plan, guard: ApplyGuard<'_>) -> Result<()> {
    apply_for(plan, guard, Operation::Uninstall)
}

pub(crate) fn apply_for(plan: &Plan, guard: ApplyGuard<'_>, operation: Operation) -> Result<()> {
    if plan.operation() != operation {
        return Err(SetupError::PlanMismatch);
    }
    self::plan::apply(plan, guard)
}

fn plan(
    env: &Env,
    project: &Path,
    id: HarnessId,
    scope: Scope,
    intent: Intent<'_>,
) -> Result<Plan> {
    let files = paths::files(
        env,
        project,
        id,
        scope,
        matches!(intent, Intent::Remove { .. }),
    )?;
    let mut changes = Vec::new();
    let mut auxiliary = Vec::new();
    let mut prune = Vec::new();
    for file in files {
        let (change, receipt, dirs) = plan_file(&file, env.data_dir.as_deref(), intent)?;
        changes.extend(change);
        auxiliary.extend(receipt);
        prune.extend(dirs);
    }
    let operation = match intent {
        Intent::Install(_) => Operation::Setup,
        Intent::Remove { .. } => Operation::Uninstall,
    };
    let selection = format!("{}:{}", id.as_str(), scope.as_str());
    let divergent = detect::divergent(env, project, id, scope)?;
    let plan = Plan::build(operation, selection, changes, env.data_dir.clone())?;
    Ok(plan.with_setup_metadata(auxiliary, prune, divergent))
}

type PlannedFile = (Option<Change>, Option<Change>, Vec<PathBuf>);

fn plan_file(
    file: &TargetFile,
    data_dir: Option<&Path>,
    intent: Intent<'_>,
) -> Result<PlannedFile> {
    let path = canonical_target(&file.path)?;
    let before = Snapshot::read(&path)?;
    let provenance = Provenance::read(&path, data_dir)?;
    let replacement = file_change(path, before, &provenance, file.contents, intent)?;
    let Some(change) = replacement else {
        return Ok((None, None, Vec::new()));
    };
    record_change(change, provenance, file.contents, intent)
}

fn file_change(
    path: PathBuf,
    before: Snapshot,
    provenance: &Provenance,
    contents: Contents,
    intent: Intent<'_>,
) -> Result<Option<Change>> {
    let after = match contents {
        Contents::Config(format) => config_after(format, &path, &before, provenance, intent)?,
        Contents::Plugin(template) => plugin_after(&path, &before, template, intent)?,
    };
    let backup = matches!(contents, Contents::Config(_)) && !provenance.was_created();
    Change::new(path, before, after, backup)
}

fn record_change(
    change: Change,
    provenance: Provenance,
    contents: Contents,
    intent: Intent<'_>,
) -> Result<PlannedFile> {
    let (receipt, dirs) = match intent {
        Intent::Install(_) => {
            let owned_before = config_owned_at(change.path(), change.before(), contents)?;
            (provenance.installed(&change, owned_before)?, Vec::new())
        }
        Intent::Remove { .. } => {
            let dirs = provenance.created_dirs(change.path());
            (provenance.removed()?, dirs)
        }
    };
    Ok((Some(change), receipt, dirs))
}

fn config_owned_at(path: &Path, live: &Snapshot, contents: Contents) -> Result<bool> {
    match contents {
        Contents::Config(format) => {
            let Some(text) = live.text(path)? else {
                return Ok(false);
            };
            config_edit(format, path, text, Edit::Remove { original: None })
                .map(|edited| edited.is_some())
        }
        Contents::Plugin(bytes) => Ok(live.bytes.as_deref() == Some(bytes)),
    }
}

fn config_after(
    format: Format,
    path: &Path,
    before: &Snapshot,
    provenance: &Provenance,
    intent: Intent<'_>,
) -> Result<Option<Vec<u8>>> {
    let current = before.text(path)?;
    match intent {
        Intent::Install(program) => {
            let changed = config_edit(
                format,
                path,
                current.unwrap_or_else(|| format.empty()),
                Edit::Install(program),
            )?;
            Ok(changed
                .map(String::into_bytes)
                .or_else(|| before.bytes.clone()))
        }
        Intent::Remove { .. } => {
            let Some(current) = current else {
                return Ok(None);
            };
            remove_config(format, path, current, provenance, before)
        }
    }
}

fn remove_config(
    format: Format,
    path: &Path,
    current: &str,
    provenance: &Provenance,
    before: &Snapshot,
) -> Result<Option<Vec<u8>>> {
    let original = provenance
        .original_text(path)?
        .or_else(|| provenance.was_created().then(|| format.empty()));
    let remove = Edit::Remove { original };
    let Some(updated) = config_edit(format, path, current, remove)? else {
        return Ok(before.bytes.clone());
    };
    if let Some(original) = exact_original(format, path, provenance, before)? {
        return Ok(Some(original.as_bytes().to_vec()));
    }
    if provenance.was_created() && empty_config(format, &updated) {
        return Ok(None);
    }
    Ok(Some(updated.into_bytes()))
}

fn exact_original<'a>(
    format: Format,
    path: &Path,
    provenance: &'a Provenance,
    before: &Snapshot,
) -> Result<Option<&'a str>> {
    let original = provenance.original_text(path)?;
    if provenance.exact_installation(before)
        && let Some(text) = original
        && config_edit(format, path, text, Edit::Remove { original })?.is_none()
    {
        return Ok(original);
    }
    Ok(None)
}

fn empty_config(format: Format, text: &str) -> bool {
    match format {
        Format::Json(_) => parse_json(text).is_ok_and(|root| root.is_empty()),
        _ => text.trim().is_empty(),
    }
}

fn config_edit(
    format: Format,
    path: &Path,
    source: &str,
    edit: Edit<'_>,
) -> Result<Option<String>> {
    format
        .edit(source, edit)
        .map_err(|error| SetupError::parse(path, error))
}

fn plugin_after(
    path: &Path,
    before: &Snapshot,
    template: &[u8],
    intent: Intent<'_>,
) -> Result<Option<Vec<u8>>> {
    let live = before.bytes.as_deref();
    match intent {
        Intent::Install(_) if live.is_none_or(|bytes| bytes == template) => {
            Ok(Some(template.to_vec()))
        }
        Intent::Install(_) => Err(SetupError::Conflict(path.into())),
        Intent::Remove { force } if force || live.is_none_or(|bytes| bytes == template) => Ok(None),
        Intent::Remove { .. } => Err(SetupError::ModifiedPlugin(path.into())),
    }
}
