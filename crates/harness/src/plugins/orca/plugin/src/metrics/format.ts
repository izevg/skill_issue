import type { Skill } from '../protocol'

export const dot = ' \u00b7 '

export function clampPastTimestamp(ts: number, now = Date.now()): number {
  return Math.min(ts, now)
}

export function formatCompactCount(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return '-'
  const sign = value < 0 ? '-' : ''
  const abs = Math.abs(value)
  if (abs >= 1_000_000) return `${sign}${(abs / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`
  if (abs >= 100_000) return `${sign}${Math.round(abs / 1_000)}K`
  if (abs >= 1_000) return `${sign}${(abs / 1_000).toFixed(1).replace(/\.0$/, '')}K`
  return `${sign}${Math.round(abs)}`
}

export function formatDurationMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return '-'
  if (ms >= 1_000) return `${(ms / 1_000).toFixed(1)}s`
  const rounded = Number.isInteger(ms) ? ms : Number(ms.toFixed(1))
  return `${rounded} ms`
}

export function formatLatencyPair(p50: number | null, p95: number | null): string {
  if (p50 === null && p95 === null) return '-'
  return `p50 ${formatDurationMs(p50)}${dot}p95 ${formatDurationMs(p95)}`
}

export function formatPercent(numerator: number | null, denominator: number | null): string {
  if (numerator === null || denominator === null || denominator <= 0) return 'N/A'
  return `${((numerator / denominator) * 100).toFixed(1)}%`
}

export function savingsRatio(saved: number | null, baseline: number | null): number | null {
  if (saved === null || baseline === null || baseline <= 0) return null
  return saved / baseline
}

export function savingsTone(ratio: number): 'danger' | 'success' | 'accent' {
  if (ratio < 0) return 'danger'
  return ratio >= 0.5 ? 'success' : 'accent'
}

const standingPriority: Record<string, number> = {
  delivered: 0,
  load_requested: 1,
  recommended: 2,
  stale: 3
}

function skillPriority(skill: Skill): number {
  const rank = standingPriority[skill.standing]
  if (rank !== undefined) return rank
  return skill.pinned ? 4 : 5
}

const activeStandings = new Set(['delivered', 'load_requested', 'recommended', 'stale'])

export function isPrimarySkill(skill: Skill): boolean {
  return skill.pinned || activeStandings.has(skill.standing)
}

export function isAbstainedSkill(skill: Skill): boolean {
  return !isPrimarySkill(skill)
}

export function sortSessionSkills(skills: Skill[]): Skill[] {
  return [...skills].sort((left, right) => {
    const rankDiff = skillPriority(left) - skillPriority(right)
    if (rankDiff !== 0) return rankDiff
    const probDiff = (right.probability ?? -1) - (left.probability ?? -1)
    if (probDiff !== 0) return probDiff
    return left.id.localeCompare(right.id)
  })
}

export function partitionSessionSkills(skills: Skill[]): { primary: Skill[]; abstained: Skill[] } {
  const primary: Skill[] = []
  const abstained: Skill[] = []
  for (const skill of sortSessionSkills(skills)) {
    if (isAbstainedSkill(skill)) abstained.push(skill)
    else primary.push(skill)
  }
  return { primary, abstained }
}
