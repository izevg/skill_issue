use std::{
    fs::{self, File, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

use skill_issue_application::ApplicationError;
use skill_issue_domain::safety::{ObjId, WalkOutcome};

use super::{Node, contain_io, containment::child_path, denied};
use crate::digest::sha256_hex;

const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const REPARSE_POINT: u32 = 0x400;
const SHARE_READ_WRITE: u32 = 3;

pub(in crate::library_fs) enum Entry {
    Node(Node),
    Link(ObjId, String),
}

impl Node {
    pub(in crate::library_fs) fn anchor(path: &Path) -> Result<Self, ApplicationError> {
        let canonical = dunce::canonicalize(path).map_err(contain_io)?;
        let dir = open(&canonical)?;
        require_directory(&dir.file)?;
        ensure_current(&dir)?;
        Ok(dir)
    }

    pub(in crate::library_fs) fn write_lock(
        &self,
        backup_root: &Path,
        shared: bool,
    ) -> Result<File, ApplicationError> {
        let _guard = pin_directory(self)?;
        let directory = lock_directory(backup_root)?;
        let _lock_guard = pin_directory(&directory)?;
        let key = sha256_hex(self.path.as_os_str().as_encoded_bytes());
        let lock = open_lock(&directory, &key)?;
        if shared {
            lock.lock_shared().map_err(contain_io)?;
        } else {
            lock.lock().map_err(contain_io)?;
        }
        Ok(lock)
    }
}

fn lock_directory(root: &Path) -> Result<Node, ApplicationError> {
    let root = Node::anchor(root)?;
    const LOCKS: &str = ".repair-locks";
    create_directory(&root, LOCKS)?;
    match lookup(&root, LOCKS)? {
        Entry::Node(directory) if directory.is_dir => Ok(directory),
        _ => Err(denied(WalkOutcome::EscapeDenied)),
    }
}

fn open_lock(directory: &Node, key: &str) -> Result<File, ApplicationError> {
    let path = child_path(&directory.path, key)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
        .map_err(contain_io)?;
    let metadata = lock.metadata().map_err(contain_io)?;
    if !metadata.is_file() || is_reparse(&metadata) {
        return Err(denied(WalkOutcome::EscapeDenied));
    }
    Ok(lock)
}

fn identity(file: &File) -> Result<ObjId, ApplicationError> {
    let handle =
        same_file::Handle::from_file(file.try_clone().map_err(contain_io)?).map_err(contain_io)?;
    let mut hash = DefaultHasher::new();
    handle.hash(&mut hash);
    Ok(ObjId {
        dev: 0,
        ino: hash.finish(),
    })
}

fn open(path: &Path) -> Result<Node, ApplicationError> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path)
        .map_err(contain_io)?;
    Ok(Node {
        id: identity(&file)?,
        is_dir: file.metadata().map_err(contain_io)?.is_dir(),
        file,
        path: path.to_owned(),
    })
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & REPARSE_POINT != 0
}

fn require_directory(file: &File) -> Result<(), ApplicationError> {
    let metadata = file.metadata().map_err(contain_io)?;
    if !metadata.is_dir() || is_reparse(&metadata) {
        return Err(denied(WalkOutcome::EscapeDenied));
    }
    Ok(())
}

pub(in crate::library_fs) fn list(dir: &Node) -> Result<Vec<String>, ApplicationError> {
    let _guard = pin_directory(dir)?;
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
    let _guard = pin_directory(parent)?;
    let path = child_path(&parent.path, name)?;
    let node = open(&path)?;
    let metadata = node.file.metadata().map_err(contain_io)?;
    if metadata.is_symlink() {
        return read_link(&node);
    }
    if is_reparse(&metadata) {
        return Err(denied(WalkOutcome::EscapeDenied));
    }
    ensure_current(&node)?;
    Ok(Entry::Node(node))
}

fn read_link(node: &Node) -> Result<Entry, ApplicationError> {
    let target = fs::read_link(&node.path).map_err(contain_io)?;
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

// Open every ancestor without FILE_SHARE_DELETE before using a name below it.
fn pin_directory(dir: &Node) -> Result<Vec<File>, ApplicationError> {
    let mut pins = Vec::new();
    for path in dir
        .path
        .ancestors()
        .filter(|path| path.has_root())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(path)
            .map_err(contain_io)?;
        require_directory(&file)?;
        pins.push(file);
    }
    ensure_current(dir)?;
    Ok(pins)
}

pub(in crate::library_fs) fn verify_directory(dir: &Node) -> Result<(), ApplicationError> {
    pin_directory(dir).map(drop)
}

pub(in crate::library_fs) fn create_directory(
    parent: &Node,
    name: &str,
) -> Result<(), ApplicationError> {
    let _guard = pin_directory(parent)?;
    match fs::create_dir(child_path(&parent.path, name)?) {
        Ok(()) => ensure_current(parent),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(contain_io(error)),
    }
}

pub(in crate::library_fs) const REPLACEMENT_AVAILABLE: bool = true;

pub(in crate::library_fs) fn replace(
    parent: &Node,
    name: &str,
    source: Node,
    bytes: &[u8],
    recheck: impl FnOnce() -> Result<bool, ApplicationError>,
) -> Result<Option<ObjId>, ApplicationError> {
    let _guard = pin_directory(parent)?;
    let target = child_path(&parent.path, name)?;
    let (stage, id) = stage_replacement(parent, source, bytes)?;
    if !recheck()? {
        return Ok(None);
    }
    let persisted = stage
        .persist(target)
        .map_err(|error| contain_io(error.error))?;
    persisted.sync_all().map_err(contain_io)?;
    ensure_current(parent)?;
    Ok(Some(id))
}

fn stage_replacement(
    parent: &Node,
    source: Node,
    bytes: &[u8],
) -> Result<(tempfile::NamedTempFile, ObjId), ApplicationError> {
    let mut stage = tempfile::NamedTempFile::new_in(&parent.path).map_err(contain_io)?;
    stage.write_all(bytes).map_err(contain_io)?;
    stage
        .as_file()
        .set_permissions(source.file.metadata().map_err(contain_io)?.permissions())
        .map_err(contain_io)?;
    stage.as_file().sync_all().map_err(contain_io)?;
    let id = identity(stage.as_file())?;
    Ok((stage, id))
}

pub(in crate::library_fs) fn publish(
    parent: &Node,
    name: &str,
    bytes: &[u8],
) -> Result<(), ApplicationError> {
    let _guard = pin_directory(parent)?;
    let target = child_path(&parent.path, name)?;
    let mut stage = tempfile::NamedTempFile::new_in(&parent.path).map_err(contain_io)?;
    stage.write_all(bytes).map_err(contain_io)?;
    stage.as_file().sync_all().map_err(contain_io)?;
    let persisted = stage
        .persist_noclobber(target)
        .map_err(|error| contain_io(error.error))?;
    persisted.sync_all().map_err(contain_io)?;
    ensure_current(parent)
}

pub(in crate::library_fs) fn remove_pair(parent: &Node, id: &str) -> Result<(), ApplicationError> {
    let _guard = pin_directory(parent)?;
    let manifest = checked_regular(parent, &format!("{id}.meta.json"))?;
    let bytes = checked_regular(parent, &format!("{id}.bak"))?;
    fs::remove_file(manifest).map_err(contain_io)?;
    fs::remove_file(bytes).map_err(contain_io)?;
    ensure_current(parent)
}

fn checked_regular(parent: &Node, name: &str) -> Result<std::path::PathBuf, ApplicationError> {
    match lookup(parent, name)? {
        Entry::Node(node) if !node.is_dir => Ok(node.path),
        _ => Err(denied(WalkOutcome::EscapeDenied)),
    }
}
