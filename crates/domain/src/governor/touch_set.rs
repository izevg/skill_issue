//! Deferred 64-bit workspace domain evidence masks with expiry replacement (`THM-RG-03`).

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
    /// Non-sliding expiry timestamp in milliseconds (exclusive: expired at `now >= expires_ms`).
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

    /// True when a nonempty window has expired at `now_ms`.
    pub fn is_expired_at(&self, now_ms: u64) -> bool {
        !self.pending.is_empty() && now_ms >= self.expires_ms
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

/// Records an idempotent workspace touch (`THM-RG-03`).
///
/// When the prior window is empty OR expired (`event_ms >= focus.expires_ms`), starts a fresh
/// 5-minute window and increments `revision` on replacement of an expired nonempty window.
pub fn observe_touch(focus: TouchFocus, touch: TouchSet, event_ms: u64) -> TouchFocus {
    if touch.is_empty() {
        return focus;
    }
    if focus.is_expired_at(event_ms) {
        return TouchFocus {
            pending: touch,
            covered: focus.covered,
            revision: focus.revision.saturating_add(1),
            expires_ms: event_ms.saturating_add(TOUCH_WINDOW_MS),
        };
    }
    if focus.pending.is_empty() {
        return TouchFocus {
            pending: touch,
            covered: focus.covered,
            revision: focus.revision,
            expires_ms: event_ms.saturating_add(TOUCH_WINDOW_MS),
        };
    }
    TouchFocus {
        pending: focus.pending.union(touch),
        covered: focus.covered,
        revision: focus.revision,
        expires_ms: focus.expires_ms,
    }
}

/// Returns a live strong-bit snapshot if nonempty and unexpired at `now_ms`.
pub fn snapshot_domains(focus: TouchFocus, now_ms: u64) -> Option<(u64, u64, u64)> {
    let (touch, rev, exp) = snapshot_touch(focus, now_ms)?;
    Some((touch.strong, rev, exp))
}

/// Returns a live `(pending, revision, expires_ms)` snapshot if nonempty and unexpired at `now_ms`.
pub fn snapshot_touch(focus: TouchFocus, now_ms: u64) -> Option<(TouchSet, u64, u64)> {
    if focus.pending.is_empty() || focus.is_expired_at(now_ms) {
        return None;
    }
    Some((focus.pending, focus.revision, focus.expires_ms))
}

/// Consumes snapshot `P` with exact partial clear `(P | N) & !P` when live and fenced.
pub fn consume_snapshot(
    focus: TouchFocus,
    snapshot_strong: u64,
    expected_revision: u64,
    expected_expires_ms: u64,
    now_ms: u64,
    reset_covered: bool,
) -> TouchFocus {
    consume_used_focus(
        focus,
        FocusConsumption {
            used_strong: snapshot_strong,
            used_weak: 0,
            expected_revision,
            expected_expires_ms,
            now_ms,
            reset_covered,
        },
    )
}

/// Parameters for fenced partial consumption of used strong/weak focus bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusConsumption {
    /// Strong bits actually consumed in retrieval or `READ DOMAINS`.
    pub used_strong: u64,
    /// Weak bits actually consumed in Stage 1 lexical enrichment.
    pub used_weak: u64,
    /// Expected focus window revision.
    pub expected_revision: u64,
    /// Expected focus window expiry timestamp.
    pub expected_expires_ms: u64,
    /// Trusted commit timestamp in milliseconds.
    pub now_ms: u64,
    /// Whether a substantive topic reset replaces `covered`.
    pub reset_covered: bool,
}

/// Consumes only the actually used strong/weak bits within an unexpired fenced window,
/// replacing `covered` on topic reset while preserving concurrent additions outside `used`.
pub fn consume_used_focus(focus: TouchFocus, req: FocusConsumption) -> TouchFocus {
    let window_matches = focus.revision == req.expected_revision
        && focus.expires_ms == req.expected_expires_ms
        && !focus.is_expired_at(req.now_ms);
    if !window_matches {
        return if req.reset_covered {
            TouchFocus {
                covered: 0,
                ..focus
            }
        } else {
            focus
        };
    }
    let covered = if req.reset_covered {
        req.used_strong
    } else {
        focus.covered | req.used_strong
    };
    TouchFocus {
        pending: TouchSet {
            strong: focus.pending.strong & !req.used_strong,
            weak: focus.pending.weak & !req.used_weak,
        },
        covered,
        revision: focus.revision,
        expires_ms: focus.expires_ms,
    }
}

/// Parameters for fenced discard of prior-task touches on an explicit goal change (`R10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusDiscard {
    /// Snapshot pending strong and weak bits belonging to the prior task.
    pub snapshot: TouchSet,
    /// Expected focus window revision.
    pub expected_revision: u64,
    /// Expected focus window expiry timestamp.
    pub expected_expires_ms: u64,
    /// Trusted commit timestamp in milliseconds.
    pub now_ms: u64,
}

/// Discards prior-task snapshot bits and replaces coverage on explicit goal change while
/// preserving concurrent intervening touches and replacement windows (`R10`).
pub fn discard_prior_task_focus(focus: TouchFocus, req: FocusDiscard) -> TouchFocus {
    let window_matches = focus.revision == req.expected_revision
        && focus.expires_ms == req.expected_expires_ms
        && !focus.is_expired_at(req.now_ms);
    if !window_matches {
        return TouchFocus {
            covered: 0,
            ..focus
        };
    }
    TouchFocus {
        pending: TouchSet {
            strong: focus.pending.strong & !req.snapshot.strong,
            weak: focus.pending.weak & !req.snapshot.weak,
        },
        covered: 0,
        revision: focus.revision,
        expires_ms: focus.expires_ms,
    }
}

/// Replaces `covered` with `0` on an empty topic reset without dropping concurrent pending bits.
pub fn reset_covered_focus(focus: TouchFocus) -> TouchFocus {
    TouchFocus {
        covered: 0,
        ..focus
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
