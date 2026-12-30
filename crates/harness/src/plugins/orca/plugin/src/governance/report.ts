import { arrayField, integer, nonempty, record } from '../wire/fields'

export const evidenceLabels = {
  operator_reviewed_untested: 'Reviewed (untested)',
  local_replay_verified: 'Replay verified',
  stale_unverified: 'Stale'
}

export type Evidence = keyof typeof evidenceLabels

export type CatalogSkill = {
  root: string
  id: string
  name: string
  domain: string
  roles: string[]
  scope: string
  severity: 'Blockers' | 'Warnings' | 'Healthy'
  overlay: 'Active' | 'Quarantined' | 'No overlay'
  evidence: Evidence | null
}

type Collision = {
  left: string
  right: string
  relation: string
  overlap: number
}

type Blocker = { target: string; code: string; message: string }
type Quarantine = { namespace: string; skill: string; code: string; message: string }

export type Governance = {
  blockers: number
  blockerEntries?: Blocker[]
  collisions: Collision[]
  warnings: number
  uniqueFiles: number
  healthySkills?: number | null
  overlay: {
    enabled: boolean
    active: number
    quarantined: number
    refreshRequired: boolean
    evidence: Record<Evidence, number>
    entries: Quarantine[]
  }
  skills: CatalogSkill[]
}

function text(value: unknown): string {
  const label = nonempty(value)
  if (label === null) throw new Error('Missing skill-issue governance label.')
  return label
}

function count(value: unknown): number {
  const number = integer(value)
  if (number === null || number < 0) throw new Error('Invalid skill-issue governance count.')
  return number
}

function evidence(value: unknown): Evidence | null {
  if (value === 'operator_reviewed_untested' || value === 'local_replay_verified' || value === 'stale_unverified') return value
  return null
}

function collision(value: unknown): Collision {
  const row = record(value)
  return {
    left: `${text(row.scope_root_a)} / ${text(row.skill_a)}`,
    right: `${text(row.scope_root_b)} / ${text(row.skill_b)}`,
    relation: row.relation === 'alternative' ? 'Alternative' : 'Complement',
    overlap: count(row.overlap_bps) / 100
  }
}

function blockerEntry(value: unknown): Blocker {
  const row = record(value)
  const id = nonempty(row.skill_id)
  const root = nonempty(row.scope_root_id)
  const path = nonempty(row.path)
  const target = root && id ? `${root} / ${id}` : (path ?? id ?? root ?? nonempty(row.namespace) ?? 'Catalog')
  return { target, code: text(row.code), message: text(row.message) }
}

function quarantine(value: unknown): Quarantine {
  const row = record(value)
  const id = nonempty(row.skill_id)
  const root = nonempty(row.scope_root_id)
  return {
    namespace: nonempty(row.namespace) ?? 'Unmapped namespace',
    skill: root && id ? `${root} / ${id}` : (id ?? root ?? 'Unknown target'),
    code: text(row.reason_code), message: text(row.message)
  }
}

function evidenceCounts(value: unknown): Governance['overlay']['evidence'] {
  const data = record(value)
  return {
    operator_reviewed_untested: count(data.operator_reviewed_untested),
    local_replay_verified: count(data.local_replay_verified),
    stale_unverified: count(data.stale_unverified)
  }
}

function overlay(data: Record<string, unknown>): Governance['overlay'] {
  return {
    enabled: data.enabled === true,
    active: count(data.active_count),
    quarantined: count(data.quarantined_count),
    refreshRequired: data.refresh_required === true,
    evidence: evidenceCounts(data.evidence_breakdown),
    entries: arrayField(data, 'quarantined').map(quarantine)
  }
}

function slot(row: Record<string, unknown>): string {
  return JSON.stringify([row.scope_root_id, row.skill_id])
}

type WireRow = Record<string, unknown>

function fileKey(row: WireRow): string {
  return JSON.stringify([row.scope_root_id, row.path])
}

function matchesFile(issue: WireRow, winner: WireRow): boolean {
  return (issue.scope_root_id ?? winner.scope_root_id) === winner.scope_root_id &&
    (issue.path ?? winner.path) === winner.path &&
    (issue.skill_id ?? winner.skill_id) === winner.skill_id
}

function validationSeverity(row: WireRow, winner: WireRow): CatalogSkill['severity'] {
  const issues = arrayField(row, 'validation_issues').map(record).filter(issue => matchesFile(issue, winner))
  if (issues.some(issue => issue.severity === 'error')) return 'Blockers'
  return issues.some(issue => issue.severity === 'warning') ? 'Warnings' : 'Healthy'
}

function diagnosticSkills(winners: WireRow[], blockers: unknown[], diagnosed: unknown[]) {
  const files = new Map(winners.filter(row => nonempty(row.path)).map(row => [fileKey(row), row]))
  const severities = new Map<string, CatalogSkill['severity']>()
  for (const value of diagnosed) {
    const row = record(value)
    const winner = files.get(fileKey(row))
    if (!winner || !matchesFile(row, winner)) continue
    const severity = validationSeverity(row, winner)
    const key = slot(winner)
    if (severity !== 'Healthy' && severities.get(key) !== 'Blockers') severities.set(key, severity)
  }
  for (const value of blockers) {
    const row = record(value)
    const winner = row.path == null ? row : files.get(fileKey(row))
    if (winner && matchesFile(row, winner)) severities.set(slot(winner), 'Blockers')
  }
  return severities
}

function overlayLabel(status: unknown): CatalogSkill['overlay'] {
  if (status === 'quarantined') return 'Quarantined'
  if (status === 'active') return 'Active'
  return 'No overlay'
}

function catalogSkill(value: unknown, severities: Map<string, CatalogSkill['severity']>): CatalogSkill {
  const row = record(value)
  const id = text(row.skill_id)
  const overlay = overlayLabel(row.overlay_status)
  return {
    root: text(row.scope_root_id), id, name: nonempty(row.name) ?? id,
    domain: nonempty(row.domain) ?? 'Unassigned', roles: arrayField(row, 'roles').map(text),
    scope: nonempty(row.scope_tier) ?? 'Unknown', overlay, evidence: evidence(row.evidence_status),
    severity: overlay === 'Quarantined' ? 'Blockers' : severities.get(slot(row)) ?? 'Healthy'
  }
}

export function parseGovernance(data: Record<string, unknown>, issues: Record<string, unknown>): Governance {
  const hygiene = record(data.hygiene)
  const facets = record(data.facets)
  const blockers = arrayField(data, 'blockers')
  const winners = arrayField(facets, 'skills').map(record)
  const severities = diagnosticSkills(winners, blockers, arrayField(issues, 'skills'))
  const healthyRaw = integer(facets.healthy_skills)
  return {
    blockers: blockers.length,
    blockerEntries: blockers.map(blockerEntry),
    collisions: arrayField(data, 'collisions').map(collision),
    warnings: count(hygiene.total_warnings), uniqueFiles: count(hygiene.unique_affected_files),
    healthySkills: healthyRaw !== null && healthyRaw >= 0 ? healthyRaw : null,
    overlay: overlay(record(data.overlay)),
    skills: winners.map(value => catalogSkill(value, severities))
  }
}
