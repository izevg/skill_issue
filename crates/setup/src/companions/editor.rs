use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use super::bundle::{Bundle, Mode, bundle_changes, bundle_root, remove_bundle_files};
use crate::io::Env;
use crate::io::plan::{Change, Operation, Plan, apply_confirmed};
use crate::io::storage::{Snapshot, metadata};
use crate::{Result, SetupError};

const PREFIX: &str = "izevg.skill-issue-";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Editor {
    VSCode,
    Cursor,
}

impl Editor {
    pub fn extensions_dir(self, env: &Env) -> Result<PathBuf> {
        match self {
            Self::VSCode => env.home_or(&env.vscode_dir, ".vscode/extensions"),
            Self::Cursor => env.home_or(&env.cursor_dir, ".cursor/extensions"),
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
    remove_bundle_files(&root, files, force)
}

type Version<'a> = ([u64; 3], Option<&'a str>);

fn parse_version(version: &str) -> Option<Version<'_>> {
    let (core, suffix) = version
        .split_once('-')
        .map_or((version, None), |(core, tail)| (core, Some(tail)));
    if suffix.is_some_and(|tail| {
        tail.split('.').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    }) {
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
    match (number(left), number(right)) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => left.cmp(right),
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
