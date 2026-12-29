//! Observation-driven handle-anchored path and symlink containment (`THM-PATH-01`..`04`).

use std::collections::BTreeSet;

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
pub enum WalkStepObservation {
    /// No-follow directory entry descended safely within the root.
    DirEntry {
        /// Opened directory object identity.
        dir_id: ObjId,
        /// Segment name.
        segment: String,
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
    if has_bad_prefix(raw) {
        return Err(WalkOutcome::EscapeDenied);
    }
    let mut comps = Vec::new();
    let mut depth: usize = 0;
    for seg in raw.split('/').filter(|s| !s.is_empty()) {
        if !push_segment(seg, &mut comps, &mut depth) {
            return Err(WalkOutcome::EscapeDenied);
        }
    }
    Ok(comps)
}

fn map_terminal_error(obs: &WalkStepObservation) -> Option<WalkOutcome> {
    match obs {
        WalkStepObservation::Missing => Some(WalkOutcome::BrokenTarget),
        WalkStepObservation::PermissionDenied => Some(WalkOutcome::PermissionDenied),
        WalkStepObservation::InvalidFileType => Some(WalkOutcome::InvalidFileType),
        WalkStepObservation::CrossMount => Some(WalkOutcome::EscapeDenied),
        WalkStepObservation::IoError => Some(WalkOutcome::IoError),
        _ => None,
    }
}

struct WalkState {
    steps: usize,
    expansions: usize,
    depth: usize,
    active_links: BTreeSet<ObjId>,
    stack: Vec<String>,
}

impl WalkState {
    fn charge_step(&mut self) -> Result<(), WalkOutcome> {
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_STEPS {
            Err(WalkOutcome::DepthExceeded)
        } else {
            Ok(())
        }
    }

    fn apply_symlink(&mut self, link_id: ObjId, target_rel: &str) -> Result<(), WalkOutcome> {
        if !self.active_links.insert(link_id) {
            return Err(WalkOutcome::SymlinkLoop);
        }
        self.expansions = self.expansions.saturating_add(1);
        if self.expansions > MAX_EXPANSIONS {
            return Err(WalkOutcome::DepthExceeded);
        }
        let target_comps = validate_relative_path(target_rel)?;
        let mut target_depth = self.depth;
        for comp in target_comps {
            self.charge_step()?;
            match comp {
                PathComponent::Dot => {}
                PathComponent::DotDot => {
                    target_depth = target_depth
                        .checked_sub(1)
                        .ok_or(WalkOutcome::EscapeDenied)?;
                }
                PathComponent::Name(_) => target_depth = target_depth.saturating_add(1),
            }
        }
        self.depth = target_depth;
        Ok(())
    }
}

fn verify_resolved(root_id: ObjId, root_name: &str, identity: PinnedFileIdentity) -> WalkOutcome {
    let borrowed: Vec<&str> = identity.display_path.iter().map(String::as_str).collect();
    if identity.root_id != root_id
        || identity.display_path.is_empty()
        || !is_path_under(&[root_name], &borrowed)
    {
        return WalkOutcome::EscapeDenied;
    }
    WalkOutcome::Ok { identity }
}

fn apply_observation(
    state: &mut WalkState,
    root_id: ObjId,
    root_name: &str,
    obs: &WalkStepObservation,
) -> Option<WalkOutcome> {
    if let Some(err) = map_terminal_error(obs) {
        return Some(err);
    }
    match obs {
        WalkStepObservation::DirEntry { segment, .. } => {
            if !is_valid_segment_name(segment) {
                return Some(WalkOutcome::EscapeDenied);
            }
            if let Err(err) = state.charge_step() {
                return Some(err);
            }
            state.depth = state.depth.saturating_add(1);
            state.stack.push(segment.clone());
            None
        }
        WalkStepObservation::SymlinkTarget {
            link_id,
            target_rel,
        } => state.apply_symlink(*link_id, target_rel).err(),
        WalkStepObservation::ResolvedFile { identity } => {
            Some(verify_resolved(root_id, root_name, identity.clone()))
        }
        _ => Some(WalkOutcome::IoError),
    }
}

/// Pure bounded containment state machine over typed adapter observations (`THM-PATH-01`..`04`).
///
/// Validates lexical safety, enforces 256-step / 16-expansion bounds, detects symlink cycles,
/// and returns only the real attested `PinnedFileIdentity` (never a fabricated handle).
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
    let mut state = WalkState {
        steps: initial.len(),
        expansions: 0,
        depth: 0,
        active_links: BTreeSet::new(),
        stack: vec![root_name.to_string()],
    };
    for obs in observations {
        if let Some(outcome) = apply_observation(&mut state, root_id, root_name, obs) {
            return outcome;
        }
    }
    WalkOutcome::BrokenTarget
}
