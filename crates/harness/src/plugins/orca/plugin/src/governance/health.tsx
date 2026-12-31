import {
  atom, Badge, Box, Button, Callout, Card, Code, Collapsible, Grid, Link, read, Row, set, Stack, Table, Text
} from 'orca'
import { Gauge, KpiTile } from '../metrics/cards'
import { dot, formatCompactCount } from '../metrics/format'
import { RateRing } from '../metrics/ring'
import type { Dashboard } from '../protocol'
import { evidenceLabels, type CatalogSkill, type Governance } from './report'

const dimensions = {
  domain: (skill: CatalogSkill) => [skill.domain],
  role: (skill: CatalogSkill) => skill.roles.length ? skill.roles : ['Unassigned'],
  scope: (skill: CatalogSkill) => [skill.scope],
  severity: (skill: CatalogSkill) => [skill.severity]
}
type Group = keyof typeof dimensions

const grouping = atom<Group>('domain')
const groupButtons: { value: Group; label: string }[] = [
  { value: 'domain', label: 'Domain' },
  { value: 'role', label: 'Role' },
  { value: 'scope', label: 'Scope' },
  { value: 'severity', label: 'Severity' }
]

function groupSkills(skills: CatalogSkill[], group: Group) {
  const groups = new Map<string, CatalogSkill[]>()
  for (const skill of skills) {
    for (const key of new Set(dimensions[group](skill))) {
      const bucket = groups.get(key) ?? []
      bucket.push(skill)
      groups.set(key, bucket)
    }
  }
  const order = group === 'severity'
    ? ['Blockers', 'Warnings', 'Healthy']
    : [...groups.keys()].sort((left, right) => {
        if (left === 'Unassigned') return 1
        if (right === 'Unassigned') return -1
        const diff = (groups.get(right)?.length ?? 0) - (groups.get(left)?.length ?? 0)
        return diff !== 0 ? diff : left.localeCompare(right)
      })
  return order.flatMap(key => {
    const bucket = groups.get(key)
    return bucket ? [{ key, skills: bucket }] : []
  })
}

function groupStatus(skills: CatalogSkill[]): string {
  const blockers = skills.filter(skill => skill.severity === 'Blockers').length
  if (blockers > 0) return `${blockers} block`
  const warnings = skills.filter(skill => skill.severity === 'Warnings').length
  if (warnings > 0) return `${warnings} warn`
  return 'clean'
}

function SkillRow({ skill }: { skill: CatalogSkill }) {
  return (
    <Row gap="xs" align="center" wrap>
      <Text size="xs" weight="semibold">{skill.name}</Text>
      <Text size="xs" muted>{skill.root}</Text>
      {skill.overlay !== 'No overlay' && (
        <Badge tone={skill.overlay === 'Quarantined' ? 'warning' : 'success'}>{skill.overlay}</Badge>
      )}
      {skill.evidence && <Badge tone={skill.evidence === 'local_replay_verified' ? 'success' : 'neutral'}>
        {evidenceLabels[skill.evidence]}
      </Badge>}
    </Row>
  )
}

function overflow(total: number, limit: number) {
  return total > limit ? <Text size="xs" muted>{`${total - limit} more in the Web UI.`}</Text> : null
}

function LibraryStratification({ skills }: { skills: CatalogSkill[] }) {
  const group = read(grouping)
  const groups = groupSkills(skills, group)
  return (
    <Stack gap="xs">
      <Row align="center" gap="xs" wrap>
        {groupButtons.map(({ value, label }) => (
          <Button key={value} size="sm" variant={group === value ? 'solid' : 'outline'} onPress={() => set(grouping, value)}>
            {label}
          </Button>
        ))}
      </Row>
      {groups.length === 0 ? <Text size="xs" muted>No skills in this worktree.</Text> : <>
        <Table
          label="Library stratification"
          maxHeight="md"
          columns={[
            { key: 'group', label: 'Group' },
            { key: 'skills', label: 'Skills', width: 'xs', align: 'end' },
            { key: 'status', label: 'Status', width: 'sm', align: 'end' }
          ]}
          rows={groups.slice(0, 20).map(entry => ({
            key: `${group}:${entry.key}`,
            cells: { group: entry.key, skills: entry.skills.length, status: groupStatus(entry.skills) }
          }))}
        />
        {groups.slice(0, 12).map(entry => (
          <Collapsible key={`${group}:${entry.key}`} title={`${entry.key} (${entry.skills.length})`} defaultOpen={false}>
            <Stack gap="xs">
              {entry.skills.slice(0, 15).map(skill => (
                <SkillRow key={JSON.stringify([skill.root, skill.id])} skill={skill} />
              ))}
              {overflow(entry.skills.length, 15)}
            </Stack>
          </Collapsible>
        ))}
        {overflow(groups.length, 20)}
      </>}
    </Stack>
  )
}

function OverlaySummary({ overlay, onOpenWebUi }: {
  overlay: Governance['overlay']; onOpenWebUi?: () => Promise<void>
}) {
  if (!overlay.enabled && overlay.active === 0 && overlay.quarantined === 0) {
    return (
      <Row align="center" justify="between" gap="xs" wrap>
        <Text size="xs" muted>{`Alias overlay${dot}Off`}</Text>
        {onOpenWebUi && <Link onPress={onOpenWebUi}>Web UI</Link>}
      </Row>
    )
  }
  const total = Math.max(1, overlay.active + overlay.quarantined)
  const verified = overlay.evidence.local_replay_verified
  const reviewed = overlay.evidence.operator_reviewed_untested
  const stale = overlay.evidence.stale_unverified
  return (
    <Box border background="card" radius="md" padding="xs" gap="xs">
      <Text size="xs" weight="semibold">
        {`Overlay ${overlay.enabled ? 'enabled' : 'disabled'}${dot}${overlay.active} active / ${overlay.quarantined} quarantined`}
      </Text>
      {overlay.refreshRequired && <Callout tone="warning" title="Refresh required" />}
      <Grid columns={2} gap="xs">
        <Gauge label="Replay verified aliases" caption="Replay verified" count={String(verified)}
          value={(verified / total) * 100} tone={verified > 0 ? 'success' : 'neutral'} />
        <Gauge label="Reviewed untested aliases" caption="Reviewed (untested)" count={String(reviewed)}
          value={(reviewed / total) * 100} tone={reviewed > 0 ? 'accent' : 'neutral'} />
      </Grid>
      {stale > 0 && <Badge tone="warning">{`${evidenceLabels.stale_unverified} ${stale}`}</Badge>}
    </Box>
  )
}

function cleanlinessTone(ratio: number) {
  if (ratio >= 0.9) return 'success' as const
  return ratio >= 0.7 ? 'warning' as const : 'danger' as const
}

function CleanlinessRow({ report }: { report: Governance }) {
  const total = report.skills.length
  if (total === 0) return null
  const healthyCount = report.healthySkills != null && report.healthySkills <= total
    ? report.healthySkills
    : report.skills.filter(skill => skill.severity === 'Healthy').length
  const clean = healthyCount / total
  return (
    <Row align="center" gap="sm">
      <RateRing fraction={clean} tone={cleanlinessTone(clean)} />
      <Stack gap="xs">
        <Text size="xs" weight="semibold">Library cleanliness</Text>
        <Text size="xs" muted>{`${healthyCount} of ${total} healthy skills`}</Text>
      </Stack>
    </Row>
  )
}

function SummaryStrip({ report }: { report: Governance }) {
  const fileUnit = report.uniqueFiles === 1 ? 'file' : 'files'
  return (
    <Stack gap="xs">
      <Grid columns={3} gap="xs">
        <KpiTile label="Blockers" value={formatCompactCount(report.blockers)}
          detail={report.blockers === 0 ? 'clean' : 'blocking'} tone={report.blockers > 0 ? 'danger' : 'success'} />
        <KpiTile label="Collisions" value={formatCompactCount(report.collisions.length)}
          detail={report.collisions.length === 0 ? 'none' : 'overlap'} tone={report.collisions.length > 0 ? 'warning' : 'success'} />
        <KpiTile label="Hygiene" value={formatCompactCount(report.warnings)}
          detail={`${report.uniqueFiles} ${fileUnit}`} tone={report.warnings > 0 ? 'warning' : 'success'} />
      </Grid>
      <CleanlinessRow report={report} />
    </Stack>
  )
}

function Blockers({ rows }: { rows: NonNullable<Governance['blockerEntries']> }) {
  if (!rows.length) return null
  return (
    <Collapsible title={`Catalog blockers (${rows.length})`} defaultOpen={false}>
      <Stack gap="xs">
        <Table
          label="Blockers"
          maxHeight="md"
          columns={[
            { key: 'target', label: 'Target' },
            { key: 'code', label: 'Code', width: 'sm' }
          ]}
          rows={rows.slice(0, 12).map((row, index) => ({
            key: `${row.code}:${row.target}:${index}`,
            cells: { target: row.target, code: row.code }
          }))}
        />
        {overflow(rows.length, 12)}
      </Stack>
    </Collapsible>
  )
}

function Collisions({ rows }: { rows: Governance['collisions'] }) {
  if (!rows.length) return null
  return (
    <Collapsible title={`Collisions (${rows.length})`} defaultOpen={false}>
      <Stack gap="xs">
        <Table
          label="Collisions"
          maxHeight="md"
          columns={[
            { key: 'pair', label: 'Pair' },
            { key: 'type', label: 'Type', width: 'sm' },
            { key: 'overlap', label: 'Overlap', width: 'xs', align: 'end' }
          ]}
          rows={rows.slice(0, 12).map(row => ({
            key: JSON.stringify([row.left, row.right, row.relation]),
            cells: { pair: `${row.left}${dot}${row.right}`, type: row.relation, overlap: `${row.overlap}%` }
          }))}
        />
        {overflow(rows.length, 12)}
      </Stack>
    </Collapsible>
  )
}

function Quarantined({ rows }: { rows: Governance['overlay']['entries'] }) {
  if (!rows.length) return null
  return (
    <Collapsible title={`Quarantined overlays (${rows.length})`} defaultOpen={false}>
      <Stack gap="xs">
        {rows.slice(0, 12).map((row, index) => (
          <Box key={index} border="warning" background="card" radius="sm" padding="xs" gap="xs">
            <Text size="xs" weight="semibold">{`${row.namespace}${dot}${row.skill}`}</Text>
            <Code>{row.code}</Code>
            <Text size="xs" muted>{row.message}</Text>
          </Box>
        ))}
        {overflow(rows.length, 12)}
      </Stack>
    </Collapsible>
  )
}

export function GovernanceView({ data, onOpenWebUi }: { data: Dashboard; onOpenWebUi?: () => Promise<void> }) {
  const report = data.governance
  return (
    <Card title="Governance">
      <Stack gap="sm">
        {data.governanceError && (
          <Callout title="Governance refresh failed" tone="warning">
            <Text size="xs">{data.governanceError}</Text>
          </Callout>
        )}
        {!report && !data.governanceError && <Text muted size="xs">Governance is unavailable on this server.</Text>}
        {report && (
          <Stack gap="sm">
            <SummaryStrip report={report} />
            <OverlaySummary overlay={report.overlay} onOpenWebUi={onOpenWebUi} />
            <LibraryStratification skills={report.skills} />
            <Blockers rows={report.blockerEntries ?? []} />
            <Collisions rows={report.collisions} />
            <Quarantined rows={report.overlay.entries} />
          </Stack>
        )}
      </Stack>
    </Card>
  )
}
