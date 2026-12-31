use std::{
    fs::{File, Permissions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use rustix::fs::{self, AtFlags, CWD, Dir, FileType, Mode, OFlags};
use skill_issue_application::ApplicationError;
use skill_issue_domain::safety::{ObjId, WalkOutcome};

use super::{Node, contain_io, denied};

const READ_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);

pub(in crate::library_fs) enum Entry {
    Node(Node),
    Link(ObjId, String),
}

impl Node {
    pub(in crate::library_fs) fn anchor(path: &Path) -> Result<Self, ApplicationError> {
        let canonical = dunce::canonicalize(path).map_err(contain_io)?;
        let flags = READ_FLAGS.union(OFlags::DIRECTORY);
        let mut fd = fs::openat(CWD, "/", flags, Mode::empty()).map_err(os_error)?;
        for component in canonical.components() {
            if let Component::Normal(name) = component {
                fd = fs::openat(&fd, name, flags, Mode::empty()).map_err(os_error)?;
            }
        }
        Self::opened(fd.into(), canonical)
    }

    fn opened(file: File, path: PathBuf) -> Result<Self, ApplicationError> {
        let metadata = file.metadata().map_err(contain_io)?;
        if !metadata.is_dir() && !metadata.is_file() {
            return Err(denied(WalkOutcome::InvalidFileType));
        }
        Ok(Self {
            file,
            path,
            is_dir: metadata.is_dir(),
            id: ObjId {
                dev: metadata.dev(),
                ino: metadata.ino(),
            },
        })
    }
}

pub(in crate::library_fs) fn list(dir: &Node) -> Result<Vec<String>, ApplicationError> {
    let mut names = Vec::new();
    for entry in Dir::read_from(&dir.file).map_err(os_error)? {
        let entry = entry.map_err(os_error)?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| denied(WalkOutcome::InvalidFileType))?;
        if !name.starts_with('.') {
            names.push(name.to_owned());
        }
    }
    names.sort_unstable();
    Ok(names)
}

pub(in crate::library_fs) fn lookup(parent: &Node, name: &str) -> Result<Entry, ApplicationError> {
    let stat = fs::statat(&parent.file, name, AtFlags::SYMLINK_NOFOLLOW).map_err(os_error)?;
    let id = ObjId {
        dev: stat.st_dev as u64,
        ino: stat.st_ino as u64,
    };
    let kind = FileType::from_raw_mode(stat.st_mode);
    if kind == FileType::Symlink {
        return read_link(parent, name, id);
    }
    if !matches!(kind, FileType::Directory | FileType::RegularFile) {
        return Err(denied(WalkOutcome::InvalidFileType));
    }
    let fd = fs::openat(&parent.file, name, READ_FLAGS, Mode::empty()).map_err(os_error)?;
    let node = Node::opened(fd.into(), parent.path.join(name))?;
    if node.id != id {
        return Err(denied(WalkOutcome::EscapeDenied));
    }
    Ok(Entry::Node(node))
}

fn read_link(parent: &Node, name: &str, id: ObjId) -> Result<Entry, ApplicationError> {
    let target = fs::readlinkat(&parent.file, name, Vec::new()).map_err(os_error)?;
    let current = fs::statat(&parent.file, name, AtFlags::SYMLINK_NOFOLLOW).map_err(os_error)?;
    if id
        != (ObjId {
            dev: current.st_dev as u64,
            ino: current.st_ino as u64,
        })
    {
        return Err(denied(WalkOutcome::EscapeDenied));
    }
    target
        .into_string()
        .map(|target| Entry::Link(id, target))
        .map_err(|_| denied(WalkOutcome::EscapeDenied))
}

fn os_error(error: rustix::io::Errno) -> ApplicationError {
    if error == rustix::io::Errno::LOOP {
        return denied(WalkOutcome::EscapeDenied);
    }
    contain_io(io::Error::from(error))
}

pub(in crate::library_fs) const REPLACEMENT_AVAILABLE: bool = true;

pub(in crate::library_fs) fn replace(
    parent: &Node,
    name: &str,
    source: Node,
    bytes: &[u8],
    recheck: impl FnOnce() -> Result<bool, ApplicationError>,
) -> Result<Option<ObjId>, ApplicationError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let temporary = format!(
        ".skill-issue-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let flags = OFlags::CREATE
        .union(OFlags::EXCL)
        .union(OFlags::CLOEXEC)
        .union(OFlags::WRONLY);
    let file = fs::openat(
        &parent.file,
        temporary.as_str(),
        flags,
        Mode::RUSR.union(Mode::WUSR),
    )
    .map_err(os_error)?;
    let mut stage = File::from(file);
    let operation = (|| {
        let id = sync_stage(&mut stage, &source.file, bytes).map_err(contain_io)?;
        if !recheck()? {
            return Ok(None);
        }
        fs::renameat(&parent.file, temporary.as_str(), &parent.file, name).map_err(os_error)?;
        Ok(Some(id))
    })();
    if matches!(operation, Ok(Some(_))) {
        parent.file.sync_all().map_err(contain_io)?;
    } else {
        fs::unlinkat(&parent.file, temporary.as_str(), AtFlags::empty()).map_err(os_error)?;
    }
    operation
}

fn sync_stage(stage: &mut File, source: &File, bytes: &[u8]) -> io::Result<ObjId> {
    stage.write_all(bytes)?;
    let mode = source.metadata()?.permissions().mode();
    stage.set_permissions(Permissions::from_mode(mode & 0o777))?;
    stage.sync_all()?;
    let metadata = stage.metadata()?;
    Ok(ObjId {
        dev: metadata.dev(),
        ino: metadata.ino(),
    })
}
