use std::collections::{BTreeMap, BTreeSet};

/// A versioned historical anchor supplied by a locked replay record.
pub struct ReplayAnchor<'a> {
    pub skill_id: &'a str,
    pub version: &'a str,
    pub last_active_turn: u64,
    pub score: f64,
}

pub struct AnchorShortlist<'a> {
    pub reserved: Vec<&'a str>,
    pub stale: Vec<&'a str>,
    pub overflow: Vec<&'a str>,
    pub fill: Vec<&'a str>,
}

/// Replays the E5 precedence rule for conflicting candidates in ranked order.
pub fn resolve_conflicts<'a>(
    ranked: &[&'a str],
    conflicts: &BTreeMap<&str, Vec<&str>>,
    scores: &BTreeMap<&str, f64>,
) -> Vec<&'a str> {
    let mut winners = Vec::new();
    let mut suppressed = Vec::new();
    for &candidate in ranked {
        if winners
            .iter()
            .any(|&winner| clear_conflict(winner, candidate, conflicts, scores))
        {
            suppressed.push(candidate);
        } else {
            winners.push(candidate);
        }
    }
    suppressed
}

fn clear_conflict(
    winner: &str,
    candidate: &str,
    conflicts: &BTreeMap<&str, Vec<&str>>,
    scores: &BTreeMap<&str, f64>,
) -> bool {
    let conflicts_with = |a, b| conflicts.get(a).is_some_and(|links| links.contains(&b));
    let gap = scores.get(winner).zip(scores.get(candidate));
    (conflicts_with(winner, candidate) || conflicts_with(candidate, winner))
        && gap.is_some_and(|(higher, lower)| higher - lower >= 0.08)
}

/// Determines whether an ignored recommendation remains inside E5's cooldown.
pub fn repeated_inside_cooldown(previous: f64, current: f64, explicit_reask: bool) -> bool {
    !explicit_reask && current - previous < 0.20
}

/// Checks the preregistered replay arm's slug constraint on a skill name.
pub fn valid_replay_skill_name(name: &str) -> bool {
    name.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

/// Runs the experimental anchor reservation stage over a preregistered ranked stream.
pub fn anchor_shortlist<'a>(
    mut anchors: Vec<ReplayAnchor<'a>>,
    versions: &BTreeMap<&str, &str>,
    ranked: &[&'a str],
    limit: usize,
    cap: usize,
) -> AnchorShortlist<'a> {
    anchors.sort_unstable_by(|a, b| {
        b.last_active_turn
            .cmp(&a.last_active_turn)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| a.skill_id.cmp(b.skill_id))
    });
    let (current, stale): (Vec<_>, Vec<_>) = anchors
        .into_iter()
        .partition(|anchor| versions.get(anchor.skill_id) == Some(&anchor.version));
    let size = current.len().min(cap).min(limit);
    let (reserved, overflow) = current.split_at(size);
    let reserved: Vec<_> = reserved.iter().map(|anchor| anchor.skill_id).collect();
    let mut seen: BTreeSet<_> = reserved.iter().copied().collect();
    let fill = ranked
        .iter()
        .copied()
        .filter(|key| versions.contains_key(key) && seen.insert(key))
        .take(limit.saturating_sub(reserved.len()))
        .collect();
    AnchorShortlist {
        reserved,
        fill,
        stale: stale.into_iter().map(|anchor| anchor.skill_id).collect(),
        overflow: overflow.iter().map(|anchor| anchor.skill_id).collect(),
    }
}
