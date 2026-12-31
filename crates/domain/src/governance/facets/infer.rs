//! Deterministic advisory domain inference for skills without explicit frontmatter `domain`.

use std::collections::BTreeSet;

/// Read-only metadata used to infer an advisory domain when none is explicitly set.
#[derive(Debug, Clone, Copy)]
pub struct DomainInferenceInput<'a> {
    /// Relative path to `SKILL.md` inside its scope root.
    pub rel_path: &'a str,
    /// Stable resolved skill identifier.
    pub skill_id: &'a str,
    /// Trigger description from frontmatter.
    pub description: &'a str,
    /// Author-supplied keywords.
    pub keywords: &'a [String],
    /// Author-supplied tags (read-only; never mutated).
    pub tags: &'a [String],
}

const PATH_DOMAINS: &[(&str, &str)] = &[
    ("architectural", "architecture"),
    ("architecture", "architecture"),
    ("arch", "architecture"),
    ("tools", "tooling"),
    ("tooling", "tooling"),
    ("security", "security"),
    ("ctf", "security"),
    ("frontend", "frontend"),
    ("ui", "frontend"),
    ("design", "frontend"),
    ("backend", "backend"),
    ("docs", "docs"),
    ("documentation", "docs"),
    ("data", "data"),
    ("analytics", "data"),
    ("finance", "finance"),
    ("testing", "testing"),
    ("tests", "testing"),
    ("devops", "devops"),
    ("infra", "devops"),
    ("workflow", "workflow"),
    ("workflows", "workflow"),
    ("research", "research"),
    ("erp", "erp"),
    ("1c", "erp"),
];

const TESTING_SLUG_TOKENS: &[&str] = &[
    "testing",
    "test",
    "tests",
    "pytest",
    "vitest",
    "playwright",
    "stryker",
    "e2e",
    "mutants",
];

const SLUG_PREFIX_RULES: &[(&str, &str)] = &[
    (
        "frontend",
        "antislop antialgorithm design- motion- taste- ui- frontend- react- css- svg- tailwind-",
    ),
    (
        "workflow",
        "orca- jira- linear- session- team- orchestration find-skills agy- antigravity- conversations",
    ),
    ("research", "tavily- research-"),
    ("security", "ctf- security- owasp-"),
    (
        "architecture",
        "dochub- architect- architecture- specular ddd- hexagonal-",
    ),
    (
        "finance",
        "family-office fundamental-investing portfolio- quantitative- macroeconometrics finance-",
    ),
    (
        "data",
        "mathematical-statistics dbt- metrics- metabase- data- analytics-",
    ),
    ("erp", "1c- erp-"),
    ("devops", "docker- k8s- kubernetes- terraform- devops-"),
    ("backend", "backend- nestjs- postgres- grpc- api-"),
    ("docs", "docs- readme- adr-"),
    ("tooling", "tooling- tool-"),
];

const CUE_TABLE: &[(&str, &str)] = &[
    (
        "testing",
        "vitest playwright pytest stryker testcontainers mutation e2e assertions unittest",
    ),
    (
        "frontend",
        "frontend css html svg wcag responsive typography animation microinteractions react viewport dashboard ui",
    ),
    (
        "security",
        "forensics pcap reverse binary binaries owasp xss ssrf rbac vulnerability cryptography security",
    ),
    (
        "architecture",
        "architecture architectural hexagonal ddd tla concurrency distributed c4 adr microservices",
    ),
    (
        "finance",
        "portfolio dcf cagr xirr var cvar macroeconometrics budgeting dividends bonds investing finance",
    ),
    (
        "data",
        "regression bayesian statistics statistical statsmodels pymc dbt metabase warehouse etl dataframe",
    ),
    (
        "devops",
        "kubernetes docker terraform helm ci cd deployment observability prometheus devops",
    ),
    (
        "backend",
        "postgresql postgres sqlite grpc graphql rest migrations nestjs backend database",
    ),
    (
        "research",
        "tavily literature citations sources crawl research",
    ),
    (
        "workflow",
        "worktree worktrees jira linear orchestration subagents kanban handoff workflow",
    ),
    ("docs", "documentation markdown openapi javadoc rustdoc"),
    ("erp", "bsl edt 1c erp"),
];

fn infer_from_path(rel_path: &str) -> Option<&'static str> {
    let parts: Vec<String> = rel_path
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let trimmed = match parts.last().map(String::as_str) {
        Some("skill.md") => &parts[..parts.len().saturating_sub(1)],
        _ => parts.as_slice(),
    };
    let parents = &trimmed[..trimmed.len().saturating_sub(1)];
    for segment in parents {
        if let Some((_, domain)) = PATH_DOMAINS.iter().find(|(key, _)| *key == segment) {
            return Some(domain);
        }
    }
    None
}

fn is_testing_slug(slug: &str) -> bool {
    slug.split(['-', '_'])
        .any(|token| TESTING_SLUG_TOKENS.contains(&token))
}

fn infer_from_slug(skill_id: &str) -> Option<&'static str> {
    let slug = skill_id.trim().to_ascii_lowercase();
    if is_testing_slug(&slug) {
        return Some("testing");
    }
    for &(domain, prefixes) in SLUG_PREFIX_RULES {
        if prefixes
            .split_ascii_whitespace()
            .any(|prefix| slug.starts_with(prefix))
        {
            return Some(domain);
        }
    }
    None
}

fn tokenize_ascii(text: &str) -> BTreeSet<String> {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|tok| tok.len() >= 2)
        .map(str::to_ascii_lowercase)
        .collect()
}

fn cue_score(cues: &str, explicit: &BTreeSet<String>, desc: &BTreeSet<String>) -> usize {
    let explicit_hits = cues
        .split_ascii_whitespace()
        .filter(|cue| explicit.contains(*cue))
        .count();
    let desc_hits = cues
        .split_ascii_whitespace()
        .filter(|cue| desc.contains(*cue))
        .count();
    explicit_hits.saturating_mul(2).saturating_add(desc_hits)
}

fn infer_from_cues(
    description: &str,
    keywords: &[String],
    tags: &[String],
) -> Option<&'static str> {
    let mut explicit = BTreeSet::new();
    for item in keywords.iter().chain(tags.iter()) {
        explicit.extend(tokenize_ascii(item));
    }
    let desc = tokenize_ascii(description);
    let mut best: Option<(&'static str, usize)> = None;
    for &(domain, cues) in CUE_TABLE {
        let score = cue_score(cues, &explicit, &desc);
        if score >= 2 && best.is_none_or(|(_, top)| score > top) {
            best = Some((domain, score));
        }
    }
    best.map(|(domain, _)| domain)
}

/// Deterministically infers an advisory domain when frontmatter/overlay leaves `domain` unset.
///
/// Strictly advisory: never mutates `workflow_only`, Stage 1 eligibility, or `delivery_identity`.
pub fn infer_advisory_domain(input: &DomainInferenceInput<'_>) -> Option<String> {
    infer_from_path(input.rel_path)
        .or_else(|| infer_from_slug(input.skill_id))
        .or_else(|| infer_from_cues(input.description, input.keywords, input.tags))
        .map(str::to_owned)
}
