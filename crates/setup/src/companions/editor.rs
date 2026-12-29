use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use super::bundle::{Bundle, Mode, apply_bundle, bundle_changes, bundle_root};
use crate::io::Env;
use crate::io::plan::{Change, Operation, Plan, apply_confirmed};
use crate::io::storage::{Snapshot, checked_child, metadata};
use crate::{Result, SetupError};

const PREFIX: &str = "izevg.skill-issue-";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Editor {
    VSCode,
    Cursor,
}

impl Editor {
    pub fn extensions_dir(self, env: &Env) -> Result<PathBuf> {
        let (override_dir, relative) = match self {
            Self::VSCode => (&env.vscode_dir, ".vscode/extensions"),
            Self::Cursor => (&env.cursor_dir, ".cursor/extensions"),
        };
        match override_dir {
            Some(path) => Ok(path.clone()),
            None => checked_child(env.home()?, Path::new(relative)),
        }
    }
}

pub fn install_editor_extension(
    env: &Env,
    editor: Editor,
    version: &str,
    files: Bundle<'_>,
) -> Result<PathBuf> {
    let extension =
        parse_version(version).ok_or_else(|| SetupError::InvalidPath(version.into()))?;
    let directory = bundle_root(&editor.extensions_dir(env)?)?;
    let root = bundle_root(&directory.join(format!("{PREFIX}{version}")))?;
    let (edits, prune) = upgrade_changes(&directory, &root, extension, files)?;
    let plan = Plan::build(
        Operation::CompanionInstall,
        format!("{editor:?} {version}"),
        edits,
        env.data_dir.clone(),
    )?
    .with_pruned_dirs(prune);
    apply_confirmed(&plan)?;
    Ok(root)
}

fn upgrade_changes(
    directory: &Path,
    root: &Path,
    extension: Version<'_>,
    files: Bundle<'_>,
) -> Result<(Vec<Change>, Vec<PathBuf>)> {
    let (mut edits, _) = bundle_changes(root, files, Mode::Install)?;
    let mut prune = Vec::new();
    for old in older_extensions(directory, extension)? {
        purge_files(&old, &mut edits, &mut prune)?;
    }
    Ok((edits, prune))
}

pub fn uninstall_editor_extension(
    env: &Env,
    editor: Editor,
    version: &str,
    files: Bundle<'_>,
    force: bool,
) -> Result<()> {
    parse_version(version).ok_or_else(|| SetupError::InvalidPath(version.into()))?;
    let root = bundle_root(&editor.extensions_dir(env)?)?.join(format!("{PREFIX}{version}"));
    apply_bundle(&root, files, Mode::Remove { force }, env.data_dir.clone())
}

type Version<'a> = ([u64; 3], Option<&'a str>);

fn parse_version(version: &str) -> Option<Version<'_>> {
    let (core, suffix) = version
        .split_once('-')
        .map_or((version, None), |(core, tail)| (core, Some(tail)));
    if suffix.is_some_and(|tail| !tail.split('.').all(valid_identifier)) {
        return None;
    }
    let mut numbers = core.split('.');
    let numeric = [
        number(numbers.next()?)?,
        number(numbers.next()?)?,
        number(numbers.next()?)?,
    ];
    numbers.next().is_none().then_some((numeric, suffix))
}

fn valid_identifier(part: &str) -> bool {
    !part.is_empty()
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !(numeric_identifier(part) && part.len() > 1 && part.starts_with('0'))
}

fn numeric_identifier(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_digit())
}

fn number(value: &str) -> Option<u64> {
    let Ok(number) = value.parse::<u64>() else {
        return None;
    };
    (value == number.to_string()).then_some(number)
}

fn older_extensions(directory: &Path, target: Version<'_>) -> Result<Vec<PathBuf>> {
    if metadata(directory)?.is_none() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for entry in read_directory(directory)? {
        let name = entry.file_name();
        let Some(version) = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX))
            .and_then(parse_version)
        else {
            continue;
        };
        let kind = entry
            .file_type()
            .map_err(|error| SetupError::io(&entry.path(), error))?;
        if kind.is_dir() && compare(version, target) == Ordering::Less {
            result.push(entry.path());
        }
    }
    Ok(result)
}

fn compare(left: Version<'_>, right: Version<'_>) -> Ordering {
    left.0.cmp(&right.0).then_with(|| match (left.1, right.1) {
        (Some(left), Some(right)) => left
            .split('.')
            .zip(right.split('.'))
            .map(|(left, right)| identifier_order(left, right))
            .find(|order| *order != Ordering::Equal)
            .unwrap_or_else(|| left.split('.').count().cmp(&right.split('.').count())),
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
    })
}

fn identifier_order(left: &str, right: &str) -> Ordering {
    match (numeric_identifier(left), numeric_identifier(right)) {
        (true, true) => left.len().cmp(&right.len()).then_with(|| left.cmp(right)),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}

fn purge_files(
    directory: &Path,
    changes: &mut Vec<Change>,
    prune: &mut Vec<PathBuf>,
) -> Result<()> {
    let mut pending = vec![directory.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in read_directory(&directory)? {
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|error| SetupError::io(&path, error))?;
            if kind.is_dir() {
                pending.push(path);
            } else {
                let live = Snapshot::read(&path)?;
                changes.extend(Change::new(path, live, None, false)?);
            }
        }
        prune.push(directory);
    }
    Ok(())
}

fn read_directory(path: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(path)
        .map_err(|error| SetupError::io(path, error))?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|error| SetupError::io(path, error))?;
    entries.sort_unstable_by_key(fs::DirEntry::file_name);
    Ok(entries)
}
