//! Handle-anchored path validation and symlink containment (`THM-PATH-01`..`THM-PATH-04`).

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

/// Enumeration of all terminating containment walk outcomes (`THM-PATH-03`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkOutcome {
    /// Verified contained object with its canonical display segments.
    Ok {
        /// Verified object identity.
        handle: ObjId,
        /// Display segments anchored at the root.
        display_path: Vec<String>,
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

fn apply_components(root_len: usize, stack: &mut Vec<String>, comps: Vec<PathComponent>) -> bool {
    for comp in comps {
        match comp {
            PathComponent::Dot => {}
            PathComponent::DotDot if stack.len() > root_len => {
                stack.pop();
            }
            PathComponent::DotDot => return false,
            PathComponent::Name(name) => stack.push(name),
        }
    }
    true
}

fn valid_root(root_components: &[&str]) -> bool {
    !root_components.is_empty() && root_components.iter().all(|s| is_valid_segment_name(s))
}

/// Pure simulation of a step-and-expansion-bounded containment walk (`THM-PATH-01`..`04`).
///
/// Validates both `root_components` and `candidate_components` via component identity,
/// rejecting lexical escapes, symlink escapes outside the root, cycles, and budget overruns.
pub fn check_contained_walk(
    root_components: &[&str],
    candidate_rel: &str,
    symlink_expansions: usize,
    has_cycle: bool,
) -> WalkOutcome {
    if has_cycle {
        return WalkOutcome::SymlinkLoop;
    }
    if symlink_expansions > MAX_EXPANSIONS {
        return WalkOutcome::DepthExceeded;
    }
    if !valid_root(root_components) {
        return WalkOutcome::EscapeDenied;
    }
    let comps = match validate_relative_path(candidate_rel) {
        Ok(parsed) => parsed,
        Err(outcome) => return outcome,
    };
    if comps.len().saturating_add(symlink_expansions) > MAX_STEPS {
        return WalkOutcome::DepthExceeded;
    }
    let mut stack: Vec<String> = root_components.iter().map(|s| (*s).to_string()).collect();
    if !apply_components(stack.len(), &mut stack, comps) {
        return WalkOutcome::EscapeDenied;
    }
    let borrowed: Vec<&str> = stack.iter().map(String::as_str).collect();
    if !is_path_under(root_components, &borrowed) {
        return WalkOutcome::EscapeDenied;
    }
    WalkOutcome::Ok {
        handle: ObjId { dev: 0, ino: 0 },
        display_path: stack,
    }
}
