//! Deferred 64-bit workspace domain evidence masks (`THM-RG-03`).

/// Non-sliding pending touch window duration (5 minutes in milliseconds).
pub const TOUCH_WINDOW_MS: u64 = 300_000;

/// Versioned domain bit assignments `(bit_index, tag_name)`.
pub const DOMAIN_BITS: &[(u32, &str)] = &[
    (0, "rust"),
    (1, "docker"),
    (2, "sql"),
    (3, "lean"),
    (4, "tla"),
    (5, "verification"),
    (6, "python"),
    (7, "typescript"),
    (8, "git"),
];

/// Bounded 64-bit strong and weak domain touch masks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TouchSet {
    /// Strong signals from canonical filenames/extensions.
    pub strong: u64,
    /// Weak signals from allowlisted workspace directory components.
    pub weak: u64,
}

impl TouchSet {
    /// Empty mask.
    pub const EMPTY: Self = Self { strong: 0, weak: 0 };

    /// True when no bits are set.
    pub fn is_empty(self) -> bool {
        self.strong == 0 && self.weak == 0
    }

    /// Idempotent bitwise union.
    pub fn union(self, other: Self) -> Self {
        Self {
            strong: self.strong | other.strong,
            weak: self.weak | other.weak,
        }
    }
}

/// Generation-scoped deferred touch window with replacement-window revision fence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TouchFocus {
    /// Pending unconsumed touches.
    pub pending: TouchSet,
    /// Strong bits already covered by a committed semantic observation.
    pub covered: u64,
    /// Revision incremented only when replacing a window (never on ordinary OR).
    pub revision: u64,
    /// Non-sliding expiry timestamp in milliseconds.
    pub expires_ms: u64,
}

impl TouchFocus {
    /// Empty focus with the given revision.
    pub const fn empty(revision: u64) -> Self {
        Self {
            pending: TouchSet::EMPTY,
            covered: 0,
            revision,
            expires_ms: 0,
        }
    }

    /// True iff pending strong bits contain at least one bit not yet in `covered`.
    pub fn has_material_delta(&self) -> bool {
        (self.pending.strong & !self.covered) != 0
    }
}

fn bit_for_tag(tag: &str) -> u64 {
    DOMAIN_BITS
        .iter()
        .find(|(_, name)| *name == tag)
        .map_or(0, |(idx, _)| 1_u64 << idx)
}

const EXACT_FILE_BITS: &[(&str, &str)] = &[
    ("cargo.toml", "rust"),
    ("cargo.lock", "rust"),
    ("dockerfile", "docker"),
];

const EXT_BITS: &[(&str, &str)] = &[
    (".rs", "rust"),
    (".sql", "sql"),
    (".lean", "lean"),
    (".tla", "tla"),
    (".cfg", "tla"),
    (".py", "python"),
    (".ts", "typescript"),
    (".tsx", "typescript"),
];

fn strong_bit_for_file(filename: &str) -> u64 {
    let lower = filename.to_ascii_lowercase();
    if let Some((_, tag)) = EXACT_FILE_BITS.iter().find(|(name, _)| *name == lower) {
        return bit_for_tag(tag);
    }
    if lower.starts_with("docker-compose") {
        return bit_for_tag("docker");
    }
    EXT_BITS
        .iter()
        .find(|(ext, _)| lower.ends_with(ext))
        .map_or(0, |(_, tag)| bit_for_tag(tag))
}

fn weak_bit_for_dir(segment: &str) -> u64 {
    match segment.to_ascii_lowercase().as_str() {
        "migrations" => bit_for_tag("sql"),
        "containers" | "docker" => bit_for_tag("docker"),
        "formal" => bit_for_tag("verification"),
        _ => 0,
    }
}

/// Maps a verified workspace-relative path to strong/weak bits.
///
/// Ignores skill roots, `SKILL.md`, and generic `.md`/`.txt`/`.toml` files.
pub fn map_workspace_path(rel_path: &str) -> TouchSet {
    let segments: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
    let Some((file, dirs)) = segments.split_last() else {
        return TouchSet::EMPTY;
    };
    let lower_file = file.to_ascii_lowercase();
    if lower_file == "skill.md"
        || dirs
            .iter()
            .any(|d| d.eq_ignore_ascii_case(".agents") || d.eq_ignore_ascii_case("skills"))
    {
        return TouchSet::EMPTY;
    }
    if (lower_file.ends_with(".md")
        || lower_file.ends_with(".txt")
        || lower_file.ends_with(".toml"))
        && !lower_file.eq_ignore_ascii_case("cargo.toml")
    {
        return TouchSet::EMPTY;
    }
    let strong = strong_bit_for_file(file);
    let weak = dirs
        .iter()
        .fold(0_u64, |acc, seg| acc | weak_bit_for_dir(seg));
    TouchSet { strong, weak }
}

/// Returns the ordered allowlisted domain tag names for a 64-bit mask.
pub fn domain_tags_for_mask(mask: u64) -> Vec<&'static str> {
    DOMAIN_BITS
        .iter()
        .filter(|(idx, _)| (mask & (1_u64 << idx)) != 0)
        .map(|(_, name)| *name)
        .collect()
}

/// Records an idempotent workspace touch without changing `revision` (`THM-RG-03`).
pub fn observe_touch(focus: TouchFocus, touch: TouchSet, event_ms: u64) -> TouchFocus {
    if touch.is_empty() {
        return focus;
    }
    let expires_ms = if focus.pending.is_empty() {
        event_ms.saturating_add(TOUCH_WINDOW_MS)
    } else {
        focus.expires_ms
    };
    TouchFocus {
        pending: focus.pending.union(touch),
        covered: focus.covered,
        revision: focus.revision,
        expires_ms,
    }
}

/// Consumes snapshot `P` with exact partial clear `(P | N) & !P` when `(revision, expires_ms)` match.
pub fn consume_snapshot(
    focus: TouchFocus,
    snapshot_strong: u64,
    expected_revision: u64,
    expected_expires_ms: u64,
    reset_covered: bool,
) -> TouchFocus {
    if focus.revision != expected_revision || focus.expires_ms != expected_expires_ms {
        return focus;
    }
    let covered = if reset_covered {
        snapshot_strong
    } else {
        focus.covered | snapshot_strong
    };
    TouchFocus {
        pending: TouchSet {
            strong: focus.pending.strong & !snapshot_strong,
            weak: focus.pending.weak,
        },
        covered,
        revision: focus.revision,
        expires_ms: focus.expires_ms,
    }
}

/// Invalidates focus on generation change, incrementing `revision` and clearing all masks.
pub fn invalidate_focus(focus: TouchFocus) -> TouchFocus {
    TouchFocus::empty(focus.revision.saturating_add(1))
}

/// Produces an empty child focus transferring zero touch evidence (`THM-RG-03`).
pub fn fork_focus(_parent: TouchFocus) -> TouchFocus {
    TouchFocus::empty(0)
}
