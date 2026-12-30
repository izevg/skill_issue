export function formatCompactCount(value) {
  if (value === null || value === undefined || !Number.isFinite(value)) return '-';
  const sign = value < 0 ? '-' : '';
  const abs = Math.abs(value);
  if (abs >= 1_000_000) return `${sign}${(abs / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`;
  if (abs >= 100_000) return `${sign}${Math.round(abs / 1_000)}K`;
  if (abs >= 1_000) return `${sign}${(abs / 1_000).toFixed(1).replace(/\.0$/, '')}K`;
  return `${sign}${Math.round(abs)}`;
}

export function formatDurationMs(ms) {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return '-';
  if (ms >= 1_000) return `${(ms / 1_000).toFixed(1)}s`;
  const rounded = Number.isInteger(ms) ? ms : Number(ms.toFixed(1));
  return `${rounded} ms`;
}

export function formatPercent(numerator, denominator) {
  if (numerator == null || denominator == null || !Number.isFinite(numerator) ||
      !Number.isFinite(denominator) || denominator <= 0) return 'N/A';
  return `${((numerator / denominator) * 100).toFixed(1)}%`;
}

export function savingsRatio(saved, baseline) {
  if (saved == null || baseline == null || !Number.isFinite(saved) ||
      !Number.isFinite(baseline) || baseline <= 0) return null;
  return saved / baseline;
}

export function savingsTone(ratio) {
  if (ratio < 0) return 'danger';
  return ratio >= 0.5 ? 'success' : 'accent';
}

function matchesWinner(issue, skill) {
  return (issue.scope_root_id ?? skill.scope_root_id) === skill.scope_root_id &&
    (issue.path ?? skill.path) === skill.path &&
    (issue.skill_id ?? skill.skill_id) === skill.skill_id;
}

function blockerWinner(blocker, slots, byPath) {
  if (!blocker.scope_root_id) return null;
  const winner = blocker.path == null
    ? slots.get(JSON.stringify([blocker.scope_root_id, blocker.skill_id]))
    : byPath.get(JSON.stringify([blocker.scope_root_id, blocker.path]));
  return winner && matchesWinner(blocker, winner) ? winner : null;
}

function fallbackLibraryHealth(audit, skills) {
  const slots = new Map();
  const byPath = new Map();
  const affected = new Set();
  // Hygiene sample paths have no root, so only scoped diagnostics identify winners.
  for (const skill of skills) {
    slots.set(JSON.stringify([skill.scope_root_id, skill.skill_id]), skill);
    if (skill.path) byPath.set(JSON.stringify([skill.scope_root_id, skill.path]), skill);
    const hasIssues = skill.validation_issues?.some(issue => matchesWinner(issue, skill));
    if (skill.overlay_status === 'quarantined' || hasIssues) affected.add(skill);
  }
  for (const blocker of audit?.blockers ?? []) {
    const winner = blockerWinner(blocker, slots, byPath);
    if (winner) affected.add(winner);
  }
  const healthy = Math.max(0, skills.length - affected.size);
  return { healthy, total: skills.length, ratio: healthy / skills.length };
}

export function libraryHealth(audit) {
  const skills = Array.isArray(audit?.facets?.skills) ? audit.facets.skills : [];
  if (skills.length === 0) return null;
  const serverHealthy = audit?.facets?.healthy_skills;
  if (Number.isInteger(serverHealthy) && serverHealthy >= 0 && serverHealthy <= skills.length) {
    return { healthy: serverHealthy, total: skills.length, ratio: serverHealthy / skills.length };
  }
  return fallbackLibraryHealth(audit, skills);
}

export function cleanlinessRatio(audit) {
  return libraryHealth(audit)?.ratio ?? null;
}

const standingPriority = {
  delivered: 0,
  load_requested: 1,
  recommended: 2,
  stale: 3,
};

function skillPriority(skill) {
  const rank = standingPriority[skill.delivery_state];
  if (rank !== undefined) return rank;
  return skill.pinned ? 4 : 5;
}

const activeStandings = new Set(['delivered', 'load_requested', 'recommended', 'stale']);

export function isPrimarySkill(skill) {
  return Boolean(skill?.pinned) || activeStandings.has(skill?.delivery_state);
}

export function isAbstainedSkill(skill) {
  return !isPrimarySkill(skill);
}

export function sortSessionSkills(skills) {
  return [...skills].sort((left, right) => {
    const rankDiff = skillPriority(left) - skillPriority(right);
    if (rankDiff !== 0) return rankDiff;
    const probDiff = (right.last_probability_bps ?? -1) - (left.last_probability_bps ?? -1);
    if (probDiff !== 0) return probDiff;
    return String(left.skill_id ?? '').localeCompare(String(right.skill_id ?? ''));
  });
}

export function partitionSessionSkills(skills) {
  const primary = [];
  const abstained = [];
  for (const skill of sortSessionSkills(skills ?? [])) {
    if (isAbstainedSkill(skill)) abstained.push(skill);
    else primary.push(skill);
  }
  return { primary, abstained };
}
