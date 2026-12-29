//! Invocation governor, tightening rules, `StableAck`, and typed cache validation.

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use crate::DomainError;

/// Maximum basis points for valid cached numeric observations.
const MAX_BPS: u16 = 10_000;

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
    /// Unbounded (permitted in global user config only).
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

    /// True when `project` is no looser than `self`.
    pub fn can_tighten_to(self, project: Self) -> bool {
        match (self, project) {
            (_, Self::Unlimited) => matches!(self, Self::Unlimited),
            (Self::Unlimited, Self::AtMost(_)) => true,
            (Self::AtMost(global), Self::AtMost(proj)) => proj.get() <= global.get(),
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

impl InvocationConfig {
    /// Merges a project-level override, rejecting any attempt to loosen global bounds.
    pub fn tighten_for_project(&self, project: &Self) -> Result<Self, DomainError> {
        if project.profile > self.profile {
            return Err(DomainError::ConfigLoosening("profile"));
        }
        if !self
            .max_posts_per_turn
            .can_tighten_to(project.max_posts_per_turn)
        {
            return Err(DomainError::ConfigLoosening("max_posts_per_turn"));
        }
        if !self
            .max_posts_per_minute
            .can_tighten_to(project.max_posts_per_minute)
        {
            return Err(DomainError::ConfigLoosening("max_posts_per_minute"));
        }
        if !self
            .max_posts_per_session
            .can_tighten_to(project.max_posts_per_session)
        {
            return Err(DomainError::ConfigLoosening("max_posts_per_session"));
        }
        if project.debounce_ms < self.debounce_ms {
            return Err(DomainError::ConfigLoosening("debounce_ms"));
        }
        if project.cache_ttl_ms > self.cache_ttl_ms {
            return Err(DomainError::ConfigLoosening("cache_ttl_ms"));
        }
        Ok(*project)
    }
}

/// Current committed POST counters at admission time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageSnapshot {
    /// Posts consumed in this turn/operation.
    pub turn: u64,
    /// Posts consumed over the lifetime of this session.
    pub session: u64,
    /// Posts consumed in the rolling 60-second endpoint window.
    pub minute: u64,
}

/// Hard-gate inputs for atomic single-POST debit admission (`THM-GOV-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionInput {
    /// Current committed usage counters.
    pub used: UsageSnapshot,
    /// Sampled monotonic/clamped current timestamp in milliseconds.
    pub now_ms: u64,
    /// Monotone HTTP 429 embargo end timestamp in milliseconds.
    pub retry_until_ms: u64,
    /// Whether the circuit breaker permits a request now.
    pub breaker_allowed: bool,
    /// Inclusive logical operation deadline in milliseconds.
    pub deadline_ms: u64,
    /// Whether authoritative durable `state.db` is readable and writable.
    pub durable_available: bool,
}

/// Reason a scorer evaluation was skipped locally without spending a POST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Observation-only event, `pull-only` push, or preflight denied.
    ObservationOnly,
    /// Duplicate prompt replay.
    Duplicate,
    /// Empty eligible catalog or shortlist.
    Empty,
    /// Whole-message acknowledgment under stable anchor.
    StableAck,
    /// Identical authorized batch within debounce window.
    Debounced,
    /// At least one finite POST ceiling reached (or lowered cap overage).
    Budget,
    /// Active HTTP 429 `retry_until_ms` backoff.
    RetryAfter,
    /// Circuit breaker denied request.
    BreakerDenied,
    /// Operation deadline expired.
    DeadlineExpired,
    /// Authoritative durable state unavailable (fail-closed against spend).
    DurableUnavailable,
    /// Another owner is currently in flight.
    InFlight,
}

/// Decision emitted by the pure invocation governor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovernorDecision {
    /// Skip without cache write or HTTP spend.
    SkipLocal(SkipReason),
    /// Serve validated fresh cache entry (zero debit).
    ServeCache,
    /// Proceed with scorer call after committing an atomic permit debit.
    CallScorer,
}

fn check_admission_gates(admission: &AdmissionInput) -> Result<(), SkipReason> {
    if !admission.durable_available {
        return Err(SkipReason::DurableUnavailable);
    }
    if !admission.breaker_allowed {
        return Err(SkipReason::BreakerDenied);
    }
    if admission.now_ms < admission.retry_until_ms {
        return Err(SkipReason::RetryAfter);
    }
    if admission.now_ms > admission.deadline_ms {
        return Err(SkipReason::DeadlineExpired);
    }
    Ok(())
}

/// Atomically debits one POST permit across all applicable counters (`THM-GOV-01`).
pub fn debit_one(
    admission: &AdmissionInput,
    config: &InvocationConfig,
) -> Result<UsageSnapshot, SkipReason> {
    check_admission_gates(admission)?;
    let within = config.max_posts_per_turn.allows(admission.used.turn)
        && config.max_posts_per_session.allows(admission.used.session)
        && config.max_posts_per_minute.allows(admission.used.minute);
    if !within {
        return Err(SkipReason::Budget);
    }
    let turn = admission
        .used
        .turn
        .checked_add(1)
        .ok_or(SkipReason::Budget)?;
    let session = admission
        .used
        .session
        .checked_add(1)
        .ok_or(SkipReason::Budget)?;
    let minute = admission
        .used
        .minute
        .checked_add(1)
        .ok_or(SkipReason::Budget)?;
    Ok(UsageSnapshot {
        turn,
        session,
        minute,
    })
}

/// Worst-case POST count for `n` skills: `ceil(n / 64) + ceil(n / 15)`.
pub fn worst_case_posts(candidate_count: usize) -> usize {
    candidate_count.div_ceil(64) + candidate_count.div_ceil(15)
}

/// Ordered candidate identity included in `AbstractCacheKey`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderedCandidateKey {
    /// Opaque handle index (`s<handle>`).
    pub handle: u32,
    /// Scope root identifier.
    pub scope_root_id: String,
    /// Skill identifier.
    pub skill_id: String,
    /// Skill content fingerprint.
    pub fingerprint: String,
    /// Approved redacted prompt text.
    pub approved_prompt: String,
}

/// Choice-mode group boundary definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceGroup {
    /// Zero-based group index.
    pub id: u32,
    /// Ordered handles belonging to this group.
    pub handles: Vec<u32>,
}

/// Abstract typed product key covering all 11 cache identity fields (`THM-GOV-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbstractCacheKey {
    /// Cache schema version.
    pub schema_version: u32,
    /// Canonical endpoint identity digest.
    pub endpoint_key: String,
    /// Trimmed model pin.
    pub model_pin: String,
    /// Effective privacy/policy revision.
    pub policy_revision: u32,
    /// Scope digest isolating project, worktree, session, generation, or `"unbound"`.
    pub scope_digest: String,
    /// Scoped catalog fingerprint.
    pub catalog_fingerprint: String,
    /// Scoring mode (`"noul"` or `"choice"`).
    pub mode: String,
    /// Prompt template revision.
    pub template_revision: u32,
    /// Exact rendered judge state bytes.
    pub rendered_state: String,
    /// Ordered candidate identities and approved prompts.
    pub ordered_candidates: Vec<OrderedCandidateKey>,
    /// Authorized request bodies preserving group boundaries.
    pub authorized_request_bodies: Vec<String>,
    /// Choice group boundaries (mandatory when `mode` is choice).
    pub choice_groups: Vec<ChoiceGroup>,
}

/// Single cached numeric observation with optional choice sentinel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedObservation {
    /// Opaque handle index.
    pub handle: u32,
    /// Quantized score in basis points `[0..=10_000]`.
    pub score_bps: u16,
    /// Zero-based group index.
    pub group_id: u32,
    /// Choice `__none__` sentinel basis points `[0..=10_000]`.
    pub none_bps: Option<u16>,
}

/// Stored cache batch with creation timestamp and TTL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheBatch {
    /// Full typed identity key.
    pub key: AbstractCacheKey,
    /// Creation timestamp in milliseconds.
    pub created_ms: u64,
    /// TTL duration in milliseconds.
    pub ttl_ms: u64,
    /// Validated numeric observations.
    pub observations: Vec<CachedObservation>,
}

fn is_choice_mode(mode: &str) -> bool {
    mode == "choice" || mode.starts_with("choice-")
}

/// Strict freshness predicate: `0 <= now_ms - created_ms < ttl_ms` (`THM-GOV-02`).
pub fn cache_is_fresh(batch: &CacheBatch, now_ms: u64) -> bool {
    now_ms >= batch.created_ms && (now_ms - batch.created_ms) < batch.ttl_ms
}

fn choice_group_valid(group: &ChoiceGroup, observations: &[CachedObservation]) -> bool {
    let rows: Vec<&CachedObservation> = observations
        .iter()
        .filter(|o| o.group_id == group.id)
        .collect();
    let row_handles: BTreeSet<u32> = rows.iter().map(|o| o.handle).collect();
    let expected: BTreeSet<u32> = group.handles.iter().copied().collect();
    let sentinel_count = rows.iter().filter(|o| o.none_bps.is_some()).count();
    rows.len() == group.handles.len() && row_handles == expected && sentinel_count == 1
}

/// Validates complete handle coverage, group equality, and bounded choice sentinels.
pub fn batch_complete_and_valid(
    observations: &[CachedObservation],
    key: &AbstractCacheKey,
) -> bool {
    if observations.is_empty() {
        return false;
    }
    let bounds_ok = observations
        .iter()
        .all(|o| o.score_bps <= MAX_BPS && o.none_bps.is_none_or(|nb| nb <= MAX_BPS));
    let obs_handles: Vec<u32> = observations.iter().map(|o| o.handle).collect();
    let key_handles: Vec<u32> = key.ordered_candidates.iter().map(|c| c.handle).collect();
    let unique_handles: BTreeSet<u32> = obs_handles.iter().copied().collect();
    let expected_groups: BTreeSet<u32> =
        (0..u32::try_from(key.authorized_request_bodies.len()).unwrap_or(u32::MAX)).collect();
    let obs_groups: BTreeSet<u32> = observations.iter().map(|o| o.group_id).collect();
    let choice_ok = if is_choice_mode(&key.mode) {
        let cg_ids: BTreeSet<u32> = key.choice_groups.iter().map(|g| g.id).collect();
        cg_ids == expected_groups
            && key.choice_groups.len() == expected_groups.len()
            && key
                .choice_groups
                .iter()
                .all(|g| choice_group_valid(g, observations))
    } else {
        true
    };
    bounds_ok
        && obs_handles == key_handles
        && unique_handles.len() == obs_handles.len()
        && obs_groups == expected_groups
        && choice_ok
}

/// Inputs required for the full first-matching guard decision.
pub struct DecisionInputs<'a> {
    /// Effective governor config.
    pub config: &'a InvocationConfig,
    /// True for push hooks, false for explicit pull.
    pub is_push: bool,
    /// True for duplicate prompt replay.
    pub is_duplicate: bool,
    /// True when a stable anchor exists and text is a `StableAck`.
    pub stable_ack: bool,
    /// True when eligible candidate set or shortlist is empty.
    pub empty_candidates: bool,
    /// True when batch matches last admitted batch within debounce window.
    pub debounced: bool,
    /// True when outbound preflight authorized the request.
    pub preflight_authorized: bool,
    /// Typed request cache key.
    pub request_key: &'a AbstractCacheKey,
    /// Optional cached batch candidate.
    pub cached: Option<&'a CacheBatch>,
    /// Hard-gate admission snapshot.
    pub admission: &'a AdmissionInput,
}

fn local_pre_skip(input: &DecisionInputs<'_>) -> Option<SkipReason> {
    let adaptive_push = input.is_push && input.config.profile == InvocationProfile::Adaptive;
    if input.is_duplicate {
        return Some(SkipReason::Duplicate);
    }
    if input.is_push && input.config.profile == InvocationProfile::PullOnly {
        return Some(SkipReason::ObservationOnly);
    }
    if adaptive_push && input.stable_ack {
        return Some(SkipReason::StableAck);
    }
    if input.empty_candidates {
        return Some(SkipReason::Empty);
    }
    (!input.preflight_authorized).then_some(SkipReason::ObservationOnly)
}

fn is_valid_cache_hit(input: &DecisionInputs<'_>) -> bool {
    input.cached.is_some_and(|batch| {
        batch.key == *input.request_key
            && cache_is_fresh(batch, input.admission.now_ms)
            && batch_complete_and_valid(&batch.observations, input.request_key)
    })
}

/// Pure first-matching invocation governor decision (`THM-GOV-01`, `THM-GOV-02`).
pub fn decide(input: &DecisionInputs<'_>) -> GovernorDecision {
    if let Some(reason) = local_pre_skip(input) {
        return GovernorDecision::SkipLocal(reason);
    }
    if is_valid_cache_hit(input) {
        return GovernorDecision::ServeCache;
    }
    if input.is_push && input.config.profile == InvocationProfile::Adaptive && input.debounced {
        return GovernorDecision::SkipLocal(SkipReason::Debounced);
    }
    match debit_one(input.admission, input.config) {
        Ok(_) => GovernorDecision::CallScorer,
        Err(reason) => GovernorDecision::SkipLocal(reason),
    }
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
///
/// Applies Unicode lowercase, whitespace collapse, and trailing `.`/`!` stripping only.
/// Rejects questions, paths, IDs, code, or any extra tokens.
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
