//! Observation-driven handle-anchored path and symlink containment (`THM-PATH-01`..`04`).

use std::collections::{BTreeSet, VecDeque};

/// Maximum component steps charged during a single containment walk.
pub const MAX_STEPS: usize = 256;
/// Maximum symbolic-link expansions permitted during a single containment walk.
pub const MAX_EXPANSIONS: usize = 16;

/// Portable filesystem object identity `(dev, ino)` or `(volume, file_index)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjId {
    /// Device or volume identifier.
    pub dev: u64,
    /// Inode or file index identifier.
    pub ino: u64,
}

/// Verified handle identity attested by adapter observations (`THM-PATH-01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedFileIdentity {
    /// Pinned catalog root object identity.
    pub root_id: ObjId,
    /// Opened regular file handle identity.
    pub file_handle: ObjId,
    /// Root-anchored canonical display path segments.
    pub display_path: Vec<String>,
}

/// Validated relative path segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathComponent {
    /// Current directory `.`.
    Dot,
    /// Parent directory `..`.
    DotDot,
    /// Valid single component name.
    Name(String),
}

/// Typed observation returned by the filesystem adapter during an anchored walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkStepObservation {
    /// Opened parent directory used for the no-follow lookup.
    pub parent_id: ObjId,
    /// Exact requested name within the parent directory.
    pub component: String,
    /// Result of opening the named entry.
    pub entry: WalkEntry,
}

/// Result of the adapter's no-follow lookup of one path component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkEntry {
    /// No-follow directory entry descended safely within the root.
    DirEntry {
        /// Opened directory object identity.
        dir_id: ObjId,
    },
    /// No-follow relative symbolic link encountered.
    SymlinkTarget {
        /// Symlink object identity used for cycle detection.
        link_id: ObjId,
        /// Relative link target string (must pass `validate_relative_path`).
        target_rel: String,
    },
    /// Final opened regular file with pinned root and handle identities.
    ResolvedFile {
        /// Attested file identity.
        identity: PinnedFileIdentity,
    },
    /// Entry or symlink target does not exist.
    Missing,
    /// OS denied access.
    PermissionDenied,
    /// Encountered unexpected file type.
    InvalidFileType,
    /// Cross-mount or prohibited reparse point encountered.
    CrossMount,
    /// Other OS/adapter I/O failure.
    IoError,
}

/// Enumeration of all terminating containment walk outcomes (`THM-PATH-03`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkOutcome {
    /// Verified contained object carrying the real attested `PinnedFileIdentity`.
    Ok {
        /// Attested root + file handle + canonical path identity.
        identity: PinnedFileIdentity,
    },
    /// Active symbolic-link expansion repeated an identity on the current stack.
    SymlinkLoop,
    /// Missing entry or broken symlink target.
    BrokenTarget,
    /// Step or symlink expansion budget exceeded.
    DepthExceeded,
    /// Invalid syntax, escaping `..`, cross-mount, or unrooted target.
    EscapeDenied,
    /// Permission denied by the OS/adapter.
    PermissionDenied,
    /// Wrong file type encountered.
    InvalidFileType,
    /// Unclassified I/O error.
    IoError,
}

/// Component-wise containment check preventing `/a/bc` from matching `/a/b` (`THM-PATH-02`).
pub fn is_path_under(root: &[&str], target: &[&str]) -> bool {
    target.len() >= root.len() && target[..root.len()] == *root
}

fn is_valid_segment_name(seg: &str) -> bool {
    !seg.is_empty()
        && !seg.contains('\0')
        && !seg.contains('/')
        && !seg.contains('\\')
        && !seg.contains(':')
}

fn has_bad_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    raw.is_empty() || raw.contains('\0') || raw.starts_with('/') || raw.starts_with('\\') || drive
}

fn push_segment(seg: &str, comps: &mut Vec<PathComponent>, depth: &mut usize) -> bool {
    if seg == "." {
        comps.push(PathComponent::Dot);
        return true;
    }
    if seg == ".." {
        let Some(next) = depth.checked_sub(1) else {
            return false;
        };
        *depth = next;
        comps.push(PathComponent::DotDot);
        return true;
    }
    if !is_valid_segment_name(seg) {
        return false;
    }
    *depth = depth.saturating_add(1);
    comps.push(PathComponent::Name(seg.to_string()));
    true
}

/// Parses and validates a relative path before any filesystem access (`THM-PATH-04`).
///
/// Rejects empty paths, absolute/drive/UNC prefixes, NUL bytes, Windows alternate streams,
/// backslashes, and lexically escaping `..` components.
pub fn validate_relative_path(raw: &str) -> Result<Vec<PathComponent>, WalkOutcome> {
    parse_relative_path(raw, 0)
}

fn parse_relative_path(raw: &str, mut depth: usize) -> Result<Vec<PathComponent>, WalkOutcome> {
    if has_bad_prefix(raw) {
        return Err(WalkOutcome::EscapeDenied);
    }
    let mut comps = Vec::new();
    for seg in raw.split('/').filter(|s| !s.is_empty()) {
        if !push_segment(seg, &mut comps, &mut depth) {
            return Err(WalkOutcome::EscapeDenied);
        }
    }
    if raw.ends_with('/') {
        comps.push(PathComponent::Dot);
    }
    Ok(comps)
}

fn map_terminal_error(obs: &WalkEntry) -> Option<WalkOutcome> {
    match obs {
        WalkEntry::Missing => Some(WalkOutcome::BrokenTarget),
        WalkEntry::PermissionDenied => Some(WalkOutcome::PermissionDenied),
        WalkEntry::InvalidFileType => Some(WalkOutcome::InvalidFileType),
        WalkEntry::CrossMount => Some(WalkOutcome::EscapeDenied),
        WalkEntry::IoError => Some(WalkOutcome::IoError),
        _ => None,
    }
}

enum Pending {
    Component(PathComponent),
    EndExpansion(ObjId),
}

struct WalkState {
    steps: usize,
    expansions: usize,
    pending: VecDeque<Pending>,
    active_links: BTreeSet<ObjId>,
    stack: Vec<(String, ObjId)>,
}

impl WalkState {
    fn expand(&mut self, link_id: ObjId, target_rel: &str) -> Result<(), WalkOutcome> {
        if !self.active_links.insert(link_id) {
            return Err(WalkOutcome::SymlinkLoop);
        }
        self.expansions += 1;
        if self.expansions > MAX_EXPANSIONS {
            return Err(WalkOutcome::DepthExceeded);
        }
        let target = parse_relative_path(target_rel, self.stack.len() - 1)?;
        self.steps += target.len();
        if self.steps > MAX_STEPS {
            return Err(WalkOutcome::DepthExceeded);
        }
        self.pending.push_front(Pending::EndExpansion(link_id));
        for component in target.into_iter().rev() {
            self.pending.push_front(Pending::Component(component));
        }
        Ok(())
    }

    fn requested_name(&mut self) -> Result<Option<String>, WalkOutcome> {
        while let Some(pending) = self.pending.pop_front() {
            match pending {
                Pending::Component(PathComponent::Name(name)) => return Ok(Some(name)),
                Pending::Component(PathComponent::Dot) => {}
                Pending::Component(PathComponent::DotDot) => {
                    if self.stack.len() <= 1 {
                        return Err(WalkOutcome::EscapeDenied);
                    }
                    self.stack.pop();
                }
                Pending::EndExpansion(id) => {
                    self.active_links.remove(&id);
                }
            }
        }
        Ok(None)
    }

    fn verify_file(&self, name: &str, identity: &PinnedFileIdentity) -> Result<(), WalkOutcome> {
        if self
            .pending
            .iter()
            .any(|p| matches!(p, Pending::Component(_)))
        {
            return Err(WalkOutcome::InvalidFileType);
        }
        let expected = self
            .stack
            .iter()
            .map(|(segment, _)| segment.as_str())
            .chain(std::iter::once(name));
        if identity.root_id != self.stack[0].1
            || identity
                .display_path
                .iter()
                .map(String::as_str)
                .ne(expected)
        {
            return Err(WalkOutcome::EscapeDenied);
        }
        Ok(())
    }

    fn apply(
        &mut self,
        name: String,
        obs: &WalkStepObservation,
    ) -> Result<Option<PinnedFileIdentity>, WalkOutcome> {
        if obs.component != name || self.stack.last().is_none_or(|(_, id)| *id != obs.parent_id) {
            return Err(WalkOutcome::EscapeDenied);
        }
        match &obs.entry {
            WalkEntry::DirEntry { dir_id } => self.stack.push((name, *dir_id)),
            WalkEntry::SymlinkTarget {
                link_id,
                target_rel,
            } => self.expand(*link_id, target_rel)?,
            WalkEntry::ResolvedFile { identity } => {
                self.verify_file(&name, identity)?;
                return Ok(Some(identity.clone()));
            }
            err => return Err(map_terminal_error(err).unwrap_or(WalkOutcome::IoError)),
        }
        Ok(None)
    }

    fn resolve(
        mut self,
        observations: &[WalkStepObservation],
    ) -> Result<PinnedFileIdentity, WalkOutcome> {
        let mut observations = observations.iter();
        while let Some(name) = self.requested_name()? {
            let observation = observations.next().ok_or(WalkOutcome::BrokenTarget)?;
            if let Some(file) = self.apply(name, observation)? {
                return if observations.next().is_none() {
                    Ok(file)
                } else {
                    Err(WalkOutcome::EscapeDenied)
                };
            }
        }
        Err(WalkOutcome::InvalidFileType)
    }
}

/// Walks the requested path against correlated no-follow observations (`THM-PATH-01`..`04`).
pub fn walk_observations(
    root_id: ObjId,
    root_name: &str,
    initial_rel: &str,
    observations: &[WalkStepObservation],
) -> WalkOutcome {
    if !is_valid_segment_name(root_name) {
        return WalkOutcome::EscapeDenied;
    }
    let initial = match validate_relative_path(initial_rel) {
        Ok(parsed) => parsed,
        Err(err) => return err,
    };
    if initial.len() > MAX_STEPS {
        return WalkOutcome::DepthExceeded;
    }
    let state = WalkState {
        steps: initial.len(),
        expansions: 0,
        pending: initial.into_iter().map(Pending::Component).collect(),
        active_links: BTreeSet::new(),
        stack: vec![(root_name.to_string(), root_id)],
    };
    match state.resolve(observations) {
        Ok(identity) => WalkOutcome::Ok { identity },
        Err(err) => err,
    }
}
