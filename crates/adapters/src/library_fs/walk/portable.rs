use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};

use skill_issue_application::ApplicationError;
use skill_issue_domain::safety::{ObjId, WalkOutcome};

use super::{Node, contain_io, denied};

pub(in crate::library_fs) enum Entry {
    Node(Node),
    Link(ObjId, String),
}

impl Node {
    pub(in crate::library_fs) fn anchor(path: &Path) -> Result<Self, ApplicationError> {
        let canonical = dunce::canonicalize(path).map_err(contain_io)?;
        let dir = open(&canonical)?;
        if !dir.is_dir {
            return Err(denied(WalkOutcome::InvalidFileType));
        }
        Ok(dir)
    }
}

fn open(path: &Path) -> Result<Node, ApplicationError> {
    use std::{
        hash::{DefaultHasher, Hash, Hasher},
        os::windows::fs::OpenOptionsExt,
    };
    // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(0x0220_0000)
        .open(path)
        .map_err(contain_io)?;
    let info = file.metadata().map_err(contain_io)?;
    let handle =
        same_file::Handle::from_file(file.try_clone().map_err(contain_io)?).map_err(contain_io)?;
    let mut hash = DefaultHasher::new();
    handle.hash(&mut hash);
    Ok(Node {
        file,
        path: path.to_owned(),
        id: ObjId {
            dev: 0,
            ino: hash.finish(),
        },
        is_dir: info.is_dir(),
    })
}

pub(in crate::library_fs) fn list(dir: &Node) -> Result<Vec<String>, ApplicationError> {
    let mut names = Vec::new();
    for entry in fs::read_dir(&dir.path).map_err(contain_io)? {
        let name = entry
            .map_err(contain_io)?
            .file_name()
            .into_string()
            .map_err(|_| denied(WalkOutcome::InvalidFileType))?;
        if !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names)
}

pub(in crate::library_fs) fn lookup(parent: &Node, name: &str) -> Result<Entry, ApplicationError> {
    ensure_current(parent)?;
    let path = parent.path.join(name);
    let node = open(&path)?;
    let info = node.file.metadata().map_err(contain_io)?;
    if info.is_symlink() {
        return read_link(parent, &node);
    }
    ensure_current(parent)?;
    ensure_current(&node)?;
    Ok(Entry::Node(node))
}

fn read_link(parent: &Node, node: &Node) -> Result<Entry, ApplicationError> {
    let target = fs::read_link(&node.path).map_err(contain_io)?;
    ensure_current(parent)?;
    if open(&node.path)?.id != node.id {
        return Err(denied(WalkOutcome::EscapeDenied));
    }
    Ok(Entry::Link(
        node.id,
        target.to_string_lossy().replace('\\', "/"),
    ))
}

fn ensure_current(node: &Node) -> Result<(), ApplicationError> {
    let canonical = dunce::canonicalize(&node.path).map_err(contain_io)?;
    if canonical != node.path || open(&node.path)?.id != node.id {
        return Err(denied(WalkOutcome::EscapeDenied));
    }
    Ok(())
}

pub(in crate::library_fs) const REPLACEMENT_AVAILABLE: bool = false;

pub(in crate::library_fs) fn replace(
    _parent: &Node,
    _name: &str,
    _source: &Node,
    _bytes: &[u8],
    _recheck: impl FnOnce() -> Result<bool, ApplicationError>,
) -> Result<Option<ObjId>, ApplicationError> {
    Err(contain_io(io::Error::new(
        io::ErrorKind::Unsupported,
        "Platform lacks a guarded rename",
    )))
}
