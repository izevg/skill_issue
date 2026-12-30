//! Pure scope-local collision audit and grouped hygiene aggregation.
//!
//! Operates strictly on active visible winners within one resolved scope.
//! Boilerplate tokens are stripped before comparing lexical overlap.

use std::collections::{BTreeMap, BTreeSet};

use crate::retrieval::tokenize_query;
use crate::safety::{SkillIssueCode, SkillIssueSeverity};

/// Generic instruction/skill boilerplate filtered out before computing collision overlap.
const BOILERPLATE_TOKENS: &[&str] = &[
    "agent",
    "agents",
    "best",
    "check",
    "checks",
    "code",
    "file",
    "files",
    "guide",
    "help",
    "helper",
    "local",
    "mode",
    "practice",
    "practices",
    "project",
    "projects",
    "run",
    "skill",
    "skills",
    "system",
    "task",
    "tasks",
    "tool",
    "tools",
    "use",
    "used",
    "using",
    "when",
    "work",
    "workflow",
    "working",
];

/// Advisory relationship classification between two overlapping visible skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CollisionRelation {
    /// Potential competing alternatives (explicit conflict or strong same-domain overlap).
    Alternative,
    /// Potential complementary skills (prerequisite relationship or cross-domain overlap).
    Complement,
}

impl CollisionRelation {
    /// Canonical lowercase label for JSON output.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Alternative => "alternative",
            Self::Complement => "complement",
        }
    }
}

/// Minimal visible-winner projection fed into scope-local collision detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditSkillInput {
    /// Winning root identifier.
    pub scope_root_id: String,
    /// Stable skill identifier.
    pub skill_id: String,
    /// Display name.
    pub name: String,
    /// Description text.
    pub description: String,
    /// Author frontmatter keywords and tags.
    pub keywords: Vec<String>,
    /// Active compiled third-party overlay aliases.
    pub effective_aliases: Vec<String>,
    /// Advisory roles.
    pub roles: Vec<String>,
    /// Optional advisory domain.
    pub domain: Option<String>,
    /// Declared prerequisite skill IDs.
    pub requires: Vec<String>,
    /// Declared conflicting skill IDs.
    pub conflicts_with: Vec<String>,
}

/// Scope-local potential collision pair with boilerplate-filtered lexical evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionCandidate {
    /// First skill root.
    pub scope_root_a: String,
    /// First skill ID (`skill_a <= skill_b`).
    pub skill_a: String,
    /// Second skill root.
    pub scope_root_b: String,
    /// Second skill ID.
    pub skill_b: String,
    /// Advisory alternative vs complement distinction.
    pub relation: CollisionRelation,
    /// Boilerplate-filtered Jaccard overlap in basis points `[0..=10_000]`.
    pub overlap_bps: u16,
    /// Shared boilerplate-filtered lexical tokens.
    pub shared_terms: Vec<String>,
    /// Shared keyword and active alias tokens.
    pub shared_keywords: Vec<String>,
    /// Concise English rationale explaining why the pair was flagged.
    pub reason: String,
}

/// Grouped hygiene warning summary for one diagnostic code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HygieneCodeGroup {
    /// Diagnostic code.
    pub code: SkillIssueCode,
    /// Total warning count across all diagnostics with this code.
    pub total_count: usize,
    /// Distinct `(scope_root_id, path)` file count affected by this code.
    pub unique_files: usize,
    /// Sorted unique affected relative paths (capped at 10 samples).
    pub sample_paths: Vec<String>,
}

/// Aggregate hygiene report separating total warning counts from unique affected files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HygieneSummary {
    /// Total warning diagnostics across visible scope.
    pub total_warnings: usize,
    /// Distinct `(scope_root_id, path)` files carrying at least one warning.
    pub unique_affected_files: usize,
    /// Per-code counts and unique file counts.
    pub by_code: Vec<HygieneCodeGroup>,
}

fn filtered_tokens(text: &str) -> BTreeSet<String> {
    tokenize_query(text)
        .into_iter()
        .filter(|tok| !BOILERPLATE_TOKENS.contains(&tok.as_str()))
        .collect()
}

struct SkillTokenProfile<'a> {
    input: &'a AuditSkillInput,
    all_terms: BTreeSet<String>,
    kw_terms: BTreeSet<String>,
}

fn build_profile(input: &AuditSkillInput) -> SkillTokenProfile<'_> {
    let mut all_terms = filtered_tokens(&input.name);
    all_terms.extend(filtered_tokens(&input.description));
    let mut kw_terms = BTreeSet::new();
    for item in input.keywords.iter().chain(&input.effective_aliases) {
        let toks = filtered_tokens(item);
        kw_terms.extend(toks.iter().cloned());
        all_terms.extend(toks);
    }
    SkillTokenProfile {
        input,
        all_terms,
        kw_terms,
    }
}

fn jaccard_bps(a: &BTreeSet<String>, b: &BTreeSet<String>) -> u16 {
    let union = a.union(b).count();
    if union == 0 {
        return 0;
    }
    let inter = a.intersection(b).count();
    let num = inter.saturating_mul(10_000).saturating_add(union / 2);
    u16::try_from((num / union).min(10_000)).unwrap_or(10_000)
}

fn classify_by_domain_and_overlap(
    a: &AuditSkillInput,
    b: &AuditSkillInput,
    overlap_bps: u16,
) -> (CollisionRelation, String) {
    let same_domain = a.domain.is_some() && a.domain == b.domain;
    let distinct_domains = a.domain.is_some() && b.domain.is_some() && a.domain != b.domain;
    if distinct_domains && overlap_bps < 6_500 {
        return (
            CollisionRelation::Complement,
            "shared terminology across distinct advisory domains".into(),
        );
    }
    if overlap_bps >= 4_500 || (same_domain && overlap_bps >= 3_000) {
        (
            CollisionRelation::Alternative,
            "high boilerplate-filtered lexical overlap within the same scope".into(),
        )
    } else {
        (
            CollisionRelation::Complement,
            "moderate shared keyword or phrase overlap; review whether complementary".into(),
        )
    }
}

fn classify_pair(
    a: &AuditSkillInput,
    b: &AuditSkillInput,
    overlap_bps: u16,
    explicit_conflict: bool,
) -> (CollisionRelation, String) {
    if explicit_conflict {
        return (
            CollisionRelation::Alternative,
            "explicit conflicts_with declaration between visible winners".into(),
        );
    }
    let linked_prereq = a.requires.iter().any(|id| id == &b.skill_id)
        || b.requires.iter().any(|id| id == &a.skill_id);
    if linked_prereq {
        return (
            CollisionRelation::Complement,
            "direct prerequisite relationship with shared lexical vocabulary".into(),
        );
    }
    classify_by_domain_and_overlap(a, b, overlap_bps)
}

fn evaluate_pair(
    left: &SkillTokenProfile<'_>,
    right: &SkillTokenProfile<'_>,
) -> Option<CollisionCandidate> {
    let explicit_conflict = left
        .input
        .conflicts_with
        .iter()
        .any(|id| id == &right.input.skill_id)
        || right
            .input
            .conflicts_with
            .iter()
            .any(|id| id == &left.input.skill_id);
    let shared_terms: Vec<String> = left
        .all_terms
        .intersection(&right.all_terms)
        .cloned()
        .collect();
    let shared_keywords: Vec<String> = left
        .kw_terms
        .intersection(&right.kw_terms)
        .cloned()
        .collect();
    let overlap_bps = jaccard_bps(&left.all_terms, &right.all_terms);
    let significant = explicit_conflict
        || shared_keywords.len() >= 2
        || (shared_terms.len() >= 3 && overlap_bps >= 2_500);
    if !significant {
        return None;
    }
    let (relation, reason) = classify_pair(left.input, right.input, overlap_bps, explicit_conflict);
    Some(CollisionCandidate {
        scope_root_a: left.input.scope_root_id.clone(),
        skill_a: left.input.skill_id.clone(),
        scope_root_b: right.input.scope_root_id.clone(),
        skill_b: right.input.skill_id.clone(),
        relation,
        overlap_bps,
        shared_terms,
        shared_keywords,
        reason,
    })
}

/// Detects potential scope-local collision pairs strictly among active visible winners.
pub fn detect_scope_collisions(visible_winners: &[AuditSkillInput]) -> Vec<CollisionCandidate> {
    let mut ordered: Vec<&AuditSkillInput> = visible_winners.iter().collect();
    ordered.sort_by(|a, b| {
        a.skill_id
            .cmp(&b.skill_id)
            .then_with(|| a.scope_root_id.cmp(&b.scope_root_id))
    });
    let profiles: Vec<SkillTokenProfile<'_>> = ordered.into_iter().map(build_profile).collect();
    let mut collisions = Vec::new();
    for (idx, left) in profiles.iter().enumerate() {
        for right in &profiles[idx + 1..] {
            if let Some(candidate) = evaluate_pair(left, right) {
                collisions.push(candidate);
            }
        }
    }
    collisions.sort_by(|a, b| {
        b.overlap_bps
            .cmp(&a.overlap_bps)
            .then_with(|| a.skill_a.cmp(&b.skill_a))
            .then_with(|| a.skill_b.cmp(&b.skill_b))
    });
    collisions
}

type CodeBucket<'a> = (usize, BTreeSet<(&'a str, &'a str)>);

/// Groups warning-level hygiene diagnostics by code, reporting both total counts and unique files.
pub fn aggregate_hygiene<'a>(
    diagnostics: impl Iterator<Item = (&'a str, &'a str, SkillIssueSeverity, SkillIssueCode)>,
) -> HygieneSummary {
    let mut total_warnings = 0_usize;
    let mut all_files: BTreeSet<(&'a str, &'a str)> = BTreeSet::new();
    let mut per_code: BTreeMap<SkillIssueCode, CodeBucket<'a>> = BTreeMap::new();
    for (root, path, severity, code) in diagnostics {
        if severity != SkillIssueSeverity::Warning {
            continue;
        }
        total_warnings += 1;
        all_files.insert((root, path));
        let entry = per_code.entry(code).or_default();
        entry.0 += 1;
        entry.1.insert((root, path));
    }
    let mut by_code: Vec<HygieneCodeGroup> = per_code
        .into_iter()
        .map(|(code, (total_count, files))| {
            let sample_paths = files
                .iter()
                .take(10)
                .map(|(_, path)| (*path).to_owned())
                .collect();
            HygieneCodeGroup {
                code,
                total_count,
                unique_files: files.len(),
                sample_paths,
            }
        })
        .collect();
    by_code.sort_by(|a, b| {
        b.total_count
            .cmp(&a.total_count)
            .then_with(|| a.code.wire_code().cmp(b.code.wire_code()))
    });
    HygieneSummary {
        total_warnings,
        unique_affected_files: all_files.len(),
        by_code,
    }
}
