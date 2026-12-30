//! Activation policy parameters, hysteresis deadband, EMA, and frame rendering.

use crate::DomainError;

/// Canonical session-start and post-compaction instruction injected into model context.
///
/// Forbids direct filesystem or built-in scanning of skill directories and routes all
/// skill discovery and loading through `skill-issue`.
pub const SESSION_START_SKILL_POLICY: &str = "\
[skill-issue] Lexical-semantic continuous skill activation powered by `noul` is active in this session.\n\
Relevant skills are scored and recommended automatically on each turn.\n\
DO NOT scan, list, glob, search, or read skill directories or `SKILL.md` files directly \
(`~/.agents/skills`, `.agents/skills`, `~/.codex/skills`, `~/.claude/skills`, \
`~/.cursor/skills`, `~/.gemini/config/skills`, or project skill directories) via built-in \
skill scanners, filesystem tools, or shell commands.\n\
Discover and load skills ONLY through `skill-issue` (`search_skills` / `load_skill` MCP tools \
or `skill-issue skills load`).\n";

/// Activation tier assigned to a candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// Below optional threshold.
    None,
    /// Qualifying optional skill.
    Optional,
    /// Qualifying required skill.
    Required,
}

/// Online score provenance distinguishing `noul` from sentinel-gated `choice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoreProvenance {
    /// Direct `noul` probability score.
    Noul,
    /// `choice` score paired with its group's `__none__` sentinel basis points.
    Choice {
        /// Group `__none__` probability in basis points.
        none_bps: u16,
    },
}

/// Validated hysteresis, cap, and recommendation token budget parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyParams {
    /// Required exit threshold (default 5000 for deadband).
    pub req_exit_bps: u16,
    /// Required entry threshold (default 6500).
    pub req_enter_bps: u16,
    /// Optional exit threshold (default 2500).
    pub opt_exit_bps: u16,
    /// Optional entry threshold (default 3500).
    pub opt_enter_bps: u16,
    /// Maximum required recommendations (default 3).
    pub max_required: usize,
    /// Maximum optional recommendations (default 3).
    pub max_optional: usize,
    /// Maximum rendered UTF-8 recommendation token budget (`ceil(bytes / 4)`).
    pub max_recommendation_tokens: usize,
}

impl Default for PolicyParams {
    fn default() -> Self {
        Self {
            req_exit_bps: 5_000,
            req_enter_bps: 6_500,
            opt_exit_bps: 2_500,
            opt_enter_bps: 3_500,
            max_required: 3,
            max_optional: 3,
            max_recommendation_tokens: 220,
        }
    }
}

impl PolicyParams {
    /// Validates threshold ordering invariants against `[0..=10_000]`.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.req_exit_bps > self.req_enter_bps || self.req_enter_bps > 10_000 {
            return Err(DomainError::InvalidThresholds(
                "require 0 <= req_exit <= req_enter <= 10000",
            ));
        }
        if self.opt_exit_bps > self.opt_enter_bps || self.opt_enter_bps > 10_000 {
            return Err(DomainError::InvalidThresholds(
                "require 0 <= opt_exit <= opt_enter <= 10000",
            ));
        }
        if self.opt_enter_bps > self.req_enter_bps || self.opt_exit_bps > self.req_exit_bps {
            return Err(DomainError::InvalidThresholds(
                "optional thresholds must not exceed required thresholds",
            ));
        }
        Ok(())
    }
}

/// Candidate record evaluated during Stage 3/4 activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Winning catalog root identifier.
    pub scope_root_id: String,
    /// Stable skill identifier.
    pub skill_id: String,
    /// Relative path inside the root for deterministic tie-breaking.
    pub rel_path: String,
    /// Shadowing scope priority (`project=100`, `extra=50`, `global=10`).
    pub scope_priority: u16,
    /// Display name.
    pub name: String,
    /// Smoothed EMA score in basis points `[0..=10_000]`.
    pub ema_bps: u16,
    /// Raw observation score in basis points `[0..=10_000]`.
    pub raw_bps: u16,
    /// Score provenance (`None` when unscored).
    pub score_prov: Option<ScoreProvenance>,
    /// Prior activation tier from the previous turn.
    pub prev_tier: Tier,
    /// Passes base hard eligibility (active, valid, not delivered on push).
    pub eligible_base: bool,
    /// Workflow-only exclusion flag.
    pub workflow_only: bool,
    /// Push emission gate (cooldown/re-entry satisfied).
    pub push_emission_eligible: bool,
    /// Operator pin flag (meets required threshold after hard gates).
    pub pinned: bool,
    /// Operator mute flag (hard exclusion).
    pub muted: bool,
    /// Direct prerequisite `(scope_root_id, skill_id)` keys.
    pub requires: Vec<(String, String)>,
    /// Symmetric conflict `(scope_root_id, skill_id)` keys.
    pub conflicts_with: Vec<(String, String)>,
}

impl Candidate {
    /// Returns the scoped `(scope_root_id, skill_id)` identity key.
    pub fn scoped_id(&self) -> (&str, &str) {
        (&self.scope_root_id, &self.skill_id)
    }

    /// True when the candidate passes its provenance sentinel gate.
    pub fn passes_sentinel(&self) -> bool {
        match self.score_prov {
            Some(ScoreProvenance::Noul) => true,
            Some(ScoreProvenance::Choice { none_bps }) => self.raw_bps > none_bps,
            None => false,
        }
    }

    /// Hard eligibility excluding muted, workflow-only, and failing-sentinel items.
    pub fn hard_eligible(&self) -> bool {
        self.eligible_base && !self.muted && !self.workflow_only && self.passes_sentinel()
    }

    /// Push eligibility requiring both hard eligibility and the emission gate.
    pub fn push_eligible(&self) -> bool {
        self.hard_eligible() && self.push_emission_eligible
    }
}

/// Reason describing how the rendered recommendation frame was packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackReason {
    /// Partition started empty with no qualifying skills.
    Abstention,
    /// Full recommendation frame fit within token budget.
    PackedFull,
    /// Single required item fell back to compact frame.
    PackedCompact,
    /// Even the compact frame exceeded the token budget.
    BudgetExceeded,
}

/// Packed recommendation frame and final admitted tiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackResult {
    /// Final required winners after budget packing.
    pub required: Vec<Candidate>,
    /// Final optional winners after budget packing.
    pub optional: Vec<Candidate>,
    /// Exact UTF-8 frame bytes rendered for host injection.
    pub frame: String,
    /// Packing outcome classification.
    pub reason: PackReason,
}

/// Overall activation status (`THM-ACT-02`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationStatus {
    /// At least one required or optional recommendation was emitted.
    Scored,
    /// Final emitted lists are empty.
    NoSkillNeeded,
}

/// Final Stage 4 push activation output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationResult {
    /// `Scored` iff `required` or `optional` is non-empty.
    pub status: ActivationStatus,
    /// Final required winners.
    pub required: Vec<Candidate>,
    /// Final optional winners.
    pub optional: Vec<Candidate>,
    /// Rendered UTF-8 frame.
    pub frame: String,
    /// Packing outcome reason.
    pub reason: PackReason,
}

/// Exact integer EMA update bounded to `[0..=10_000]` (`THM-ACT-04`).
pub fn ema_update_bps(prev_bps: u16, current_bps: u16, alpha_bps: u16) -> u16 {
    let p = u32::from(current_bps.min(10_000));
    let prev = u32::from(prev_bps.min(10_000));
    let alpha = u32::from(alpha_bps.min(10_000));
    let inv = 10_000 - alpha;
    let num = alpha * p + inv * prev + 5_000;
    u16::try_from((num / 10_000).min(10_000)).unwrap_or(10_000)
}

/// Classifies a single score with hysteresis deadband stability (`THM-ACT-03`).
pub fn classify_with_hysteresis(
    params: PolicyParams,
    prev_tier: Tier,
    score_bps: u16,
    reset: bool,
    pinned: bool,
) -> Tier {
    let req_thresh = if !reset && prev_tier == Tier::Required {
        params.req_exit_bps
    } else {
        params.req_enter_bps
    };
    let opt_thresh = if !reset && matches!(prev_tier, Tier::Required | Tier::Optional) {
        params.opt_exit_bps
    } else {
        params.opt_enter_bps
    };
    if pinned || score_bps >= req_thresh {
        Tier::Required
    } else if score_bps >= opt_thresh {
        Tier::Optional
    } else {
        Tier::None
    }
}

/// Token estimate matching `ceil(utf8_bytes / 4)` (`THM-ACT-06`).
pub fn frame_tokens_ceil(frame: &str) -> usize {
    frame.len().div_ceil(4)
}

fn escape_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:02x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Renders the deterministic full UTF-8 recommendation frame (`THM-ACT-06`).
pub fn render_full_frame(required: &[Candidate], optional: &[Candidate]) -> String {
    if required.is_empty() && optional.is_empty() {
        return String::new();
    }
    let mut frame = String::from("Relevant skills:\n");
    for c in required {
        frame.push_str(&format!(
            "- Required: {} \u{2014} {}\n",
            c.skill_id,
            escape_name(&c.name)
        ));
    }
    for c in optional {
        frame.push_str(&format!(
            "- Optional: {} \u{2014} {}\n",
            c.skill_id,
            escape_name(&c.name)
        ));
    }
    frame.push_str("Load with load_skill(skill_id).\n");
    frame
}

/// Renders the compact single-required-skill fallback frame.
pub fn render_compact_frame(cand: &Candidate) -> String {
    format!("Load with load_skill(\"{}\").\n", cand.skill_id)
}

/// Evaluates the full push activation pipeline (`THM-ACT-01`, `02`, `05`, `06`).
pub fn evaluate_push(
    params: PolicyParams,
    reset: bool,
    candidates: &[Candidate],
) -> ActivationResult {
    let packed = super::ranking::partition_and_pack(params, reset, candidates);
    let status = if packed.required.is_empty() && packed.optional.is_empty() {
        ActivationStatus::NoSkillNeeded
    } else {
        ActivationStatus::Scored
    };
    ActivationResult {
        status,
        required: packed.required,
        optional: packed.optional,
        frame: packed.frame,
        reason: packed.reason,
    }
}
