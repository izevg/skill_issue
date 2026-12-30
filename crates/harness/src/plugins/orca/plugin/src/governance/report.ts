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

type Quarantine = { namespace: string; skill: string; code: string; message: string }

export type Governance = {
  blockers: number
  collisions: Collision[]
  warnings: number
  uniqueFiles: number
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

function diagnosticSkills(blockers: unknown[], diagnosed: unknown[]): Map<string, CatalogSkill['severity']> {
  const severities = new Map<string, CatalogSkill['severity']>()
  for (const value of diagnosed) {
    const row = record(value)
    const issues = arrayField(row, 'validation_issues').map(record)
    if (issues.some(issue => issue.severity === 'warning')) severities.set(slot(row), 'Warnings')
  }
  for (const blocker of blockers) severities.set(slot(record(blocker)), 'Blockers')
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
  const blockers = arrayField(data, 'blockers')
  const severities = diagnosticSkills(blockers, arrayField(issues, 'skills'))
  return {
    blockers: blockers.length,
    collisions: arrayField(data, 'collisions').map(collision),
    warnings: count(hygiene.total_warnings), uniqueFiles: count(hygiene.unique_affected_files),
    overlay: overlay(record(data.overlay)),
    skills: arrayField(record(data.facets), 'skills').map(value => catalogSkill(value, severities))
  }
}
