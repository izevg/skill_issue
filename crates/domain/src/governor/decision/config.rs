//! Invocation configuration, project tightening overrides, and `StableAck` allowlist.

use std::num::NonZeroU32;

use crate::DomainError;

/// Ordered scorer invocation profile (`EveryTurn > Adaptive > PullOnly`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InvocationProfile {
    /// Never invokes the scorer on push hooks; explicit pull only.
    PullOnly,
    /// Skips stable acknowledgments and debounces identical batches.
    Adaptive,
    /// Evaluates every eligible turn (still subject to hard caps).
    EveryTurn,
}

/// Finite positive POST cap or global-only unlimited cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostLimit {
    /// At most `n` physical POST requests.
    AtMost(NonZeroU32),
    /// Unbounded (permitted in global user config only; rejected in project overrides).
    Unlimited,
}

impl PostLimit {
    /// True when `used` has remaining room strictly below this limit.
    pub fn allows(self, used: u64) -> bool {
        match self {
            Self::AtMost(cap) => used < u64::from(cap.get()),
            Self::Unlimited => true,
        }
    }

    fn tighten_with(
        self,
        override_cap: Option<Self>,
        field: &'static str,
    ) -> Result<Self, DomainError> {
        let Some(proj) = override_cap else {
            return Ok(self);
        };
        let Self::AtMost(proj_n) = proj else {
            return Err(DomainError::ConfigLoosening(field));
        };
        match self {
            Self::Unlimited => Ok(proj),
            Self::AtMost(global_n) if proj_n.get() <= global_n.get() => Ok(proj),
            Self::AtMost(_) => Err(DomainError::ConfigLoosening(field)),
        }
    }
}

/// Effective `[scorer.invocation]` configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvocationConfig {
    /// Invocation profile.
    pub profile: InvocationProfile,
    /// Per-turn/operation POST ceiling.
    pub max_posts_per_turn: PostLimit,
    /// Rolling 60-second endpoint POST ceiling.
    pub max_posts_per_minute: PostLimit,
    /// Lifetime session POST ceiling.
    pub max_posts_per_session: PostLimit,
    /// Debounce coalescing interval in milliseconds.
    pub debounce_ms: u64,
    /// Scorer cache TTL in milliseconds (`0` disables cache).
    pub cache_ttl_ms: u64,
}

/// Partial tightening-only override from `[projects."<canonical_repo_path>"]`.
///
/// Omitted fields (`None`) inherit from the global config. `PostLimit::Unlimited` is always
/// rejected even if the global config is `Unlimited`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProjectInvocationOverride {
    /// Optional profile restriction.
    pub profile: Option<InvocationProfile>,
    /// Optional finite per-turn/operation cap.
    pub max_posts_per_turn: Option<PostLimit>,
    /// Optional finite rolling 60-second cap.
    pub max_posts_per_minute: Option<PostLimit>,
    /// Optional finite lifetime session cap.
    pub max_posts_per_session: Option<PostLimit>,
    /// Optional increased debounce interval in milliseconds.
    pub debounce_ms: Option<u64>,
    /// Optional shortened cache TTL in milliseconds (`0` disables cache).
    pub cache_ttl_ms: Option<u64>,
}

fn tighten_u64_bound(
    current: u64,
    override_val: Option<u64>,
    is_min: bool,
    field: &'static str,
) -> Result<u64, DomainError> {
    let Some(val) = override_val else {
        return Ok(current);
    };
    let invalid = if is_min { val < current } else { val > current };
    if invalid {
        Err(DomainError::ConfigLoosening(field))
    } else {
        Ok(val)
    }
}

impl InvocationConfig {
    /// Applies a partial project override, rejecting any loosening or `Unlimited`.
    pub fn tighten_for_project(
        &self,
        override_cfg: &ProjectInvocationOverride,
    ) -> Result<Self, DomainError> {
        let profile = match override_cfg.profile {
            Some(p) if p > self.profile => return Err(DomainError::ConfigLoosening("profile")),
            Some(p) => p,
            None => self.profile,
        };
        Ok(Self {
            profile,
            max_posts_per_turn: self
                .max_posts_per_turn
                .tighten_with(override_cfg.max_posts_per_turn, "max_posts_per_turn")?,
            max_posts_per_minute: self
                .max_posts_per_minute
                .tighten_with(override_cfg.max_posts_per_minute, "max_posts_per_minute")?,
            max_posts_per_session: self
                .max_posts_per_session
                .tighten_with(override_cfg.max_posts_per_session, "max_posts_per_session")?,
            debounce_ms: tighten_u64_bound(
                self.debounce_ms,
                override_cfg.debounce_ms,
                true,
                "debounce_ms",
            )?,
            cache_ttl_ms: tighten_u64_bound(
                self.cache_ttl_ms,
                override_cfg.cache_ttl_ms,
                false,
                "cache_ttl_ms",
            )?,
        })
    }
}

/// Worst-case POST count for `n` skills: `ceil(n / 64) + ceil(n / 15)`.
pub fn worst_case_posts(candidate_count: usize) -> usize {
    candidate_count.div_ceil(64) + candidate_count.div_ceil(15)
}

/// Versioned whole-message EN/RU acknowledgment allowlist (Russian encoded as `\u{...}`).
const STABLE_ACKS: &[&str] = &[
    "ok",
    "okay",
    "k",
    "thanks",
    "thank you",
    "thx",
    "got it",
    "great",
    "nice",
    "cool",
    "good",
    "yes",
    "yep",
    "sure",
    "continue",
    "go ahead",
    "proceed",
    "looks good",
    "lgtm",
    "done",
    "\u{043e}\u{043a}",
    "\u{043e}\u{043a}\u{0435}\u{0439}",
    "\u{0441}\u{043f}\u{0430}\u{0441}\u{0438}\u{0431}\u{043e}",
    "\u{0441}\u{043f}\u{0441}",
    "\u{043f}\u{043e}\u{043d}\u{044f}\u{043b}",
    "\u{043f}\u{043e}\u{043d}\u{044f}\u{0442}\u{043d}\u{043e}",
    "\u{043f}\u{0440}\u{043e}\u{0434}\u{043e}\u{043b}\u{0436}\u{0430}\u{0439}",
    "\u{043f}\u{0440}\u{043e}\u{0434}\u{043e}\u{043b}\u{0436}\u{0438}",
    "\u{0434}\u{0430}",
    "\u{0445}\u{043e}\u{0440}\u{043e}\u{0448}\u{043e}",
    "\u{043e}\u{0442}\u{043b}\u{0438}\u{0447}\u{043d}\u{043e}",
    "\u{0433}\u{043e}\u{0442}\u{043e}\u{0432}\u{043e}",
    "\u{0434}\u{0430}\u{043b}\u{044c}\u{0448}\u{0435}",
];

/// Returns true iff `text` exactly matches the versioned EN/RU whole-message allowlist.
pub fn is_stable_ack(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('?') {
        return false;
    }
    let lowered = trimmed.to_lowercase();
    let stripped = lowered.trim_end_matches(['.', '!']).trim();
    if stripped.is_empty() {
        return false;
    }
    let collapsed = stripped.split_whitespace().collect::<Vec<&str>>().join(" ");
    STABLE_ACKS.contains(&collapsed.as_str())
}
