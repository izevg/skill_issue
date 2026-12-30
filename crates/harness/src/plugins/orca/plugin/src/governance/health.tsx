import { atom, Badge, Callout, Card, Code, Collapsible, Row, Select, Stack, Text, read, set } from 'orca'
import { evidenceLabels, type CatalogSkill, type Governance } from './report'
import type { Dashboard } from '../protocol'

const dimensions = {
  domain: (skill: CatalogSkill) => [skill.domain],
  role: (skill: CatalogSkill) => skill.roles.length ? skill.roles : ['Unassigned'],
  scope: (skill: CatalogSkill) => [skill.scope],
  severity: (skill: CatalogSkill) => [skill.severity]
}
type Group = keyof typeof dimensions

const grouping = atom<Group>('domain')
const options = [
  { value: 'domain', label: 'Domain' }, { value: 'role', label: 'Role' },
  { value: 'scope', label: 'Scope' }, { value: 'severity', label: 'Severity' }
]

function changeGroup(value: string) {
  if (value === 'domain' || value === 'role' || value === 'scope' || value === 'severity') set(grouping, value)
}

function groupSkills(skills: CatalogSkill[], group: Group) {
  const groups = new Map<string, CatalogSkill[]>()
  for (const skill of skills) {
    for (const key of new Set(dimensions[group](skill))) {
      const bucket = groups.get(key) ?? []
      bucket.push(skill)
      groups.set(key, bucket)
    }
  }
  const order = group === 'severity' ? ['Blockers', 'Warnings', 'Healthy'] : [...groups.keys()].sort()
  return order.flatMap(key => {
    const bucket = groups.get(key)
    return bucket ? [{ key, skills: bucket }] : []
  })
}

function SkillRow({ skill }: { skill: CatalogSkill }) {
  return <Row gap="xs" wrap>
    <Text size="sm">{skill.name}</Text>
    <Text size="sm" muted>{skill.root}</Text>
    <Badge tone={skill.overlay === 'Quarantined' ? 'warning' : 'neutral'}>{skill.overlay}</Badge>
    {skill.evidence && <Badge>{evidenceLabels[skill.evidence]}</Badge>}
  </Row>
}

function overflow(total: number, limit: number) {
  return total > limit ? <Text size="sm" muted>{total - limit} more in the Web UI.</Text> : null
}

function SkillGroups({ skills }: { skills: CatalogSkill[] }) {
  const group = read(grouping)
  const groups = groupSkills(skills, group)
  return <Stack gap="xs">
    <Select label="Group skills by" value={group} options={options} onChange={changeGroup} />
    {groups.length === 0 && <Text size="sm" muted>No skills in this worktree.</Text>}
    {groups.slice(0, 30).map(entry =>
      <Collapsible key={`${group}:${entry.key}`} title={`${entry.key} (${entry.skills.length})`}>
        <Stack gap="xs">
          {entry.skills.slice(0, 20).map(skill => <SkillRow key={JSON.stringify([skill.root, skill.id])} skill={skill} />)}
          {overflow(entry.skills.length, 20)}
        </Stack>
      </Collapsible>)}
    {overflow(groups.length, 30)}
  </Stack>
}

function Summary({ report }: { report: Governance }) {
  const { overlay } = report
  return <Stack gap="xs">
    <Row gap="xs" wrap>
      <Badge tone={report.blockers ? 'warning' : 'neutral'}>Blockers {report.blockers}</Badge>
      <Badge>Collisions {report.collisions.length}</Badge>
      <Badge>Hygiene · Warnings {report.warnings} / Unique files {report.uniqueFiles}</Badge>
    </Row>
    <Text size="sm">Overlay {overlay.enabled ? 'enabled' : 'disabled'} · {overlay.active} active / {overlay.quarantined} quarantined</Text>
    {overlay.refreshRequired && <Callout tone="warning" title="Refresh required" />}
    <Row gap="xs" wrap>
      <Badge>{evidenceLabels.operator_reviewed_untested} {overlay.evidence.operator_reviewed_untested}</Badge>
      <Badge>{evidenceLabels.local_replay_verified} {overlay.evidence.local_replay_verified}</Badge>
      <Badge>{evidenceLabels.stale_unverified} {overlay.evidence.stale_unverified}</Badge>
    </Row>
  </Stack>
}

function Collisions({ rows }: { rows: Governance['collisions'] }) {
  if (!rows.length) return null
  return <Collapsible title={`Collisions (${rows.length})`}>
    <Stack gap="xs">
      {rows.slice(0, 12).map(row => <Stack key={JSON.stringify([row.left, row.right, row.relation])} gap="xs">
        <Text size="sm">{row.left} · {row.right}</Text>
        <Row gap="xs" wrap><Badge>{row.relation}</Badge><Text size="sm">{row.overlap}%</Text></Row>
      </Stack>)}
      {overflow(rows.length, 12)}
    </Stack>
  </Collapsible>
}

function Quarantined({ rows }: { rows: Governance['overlay']['entries'] }) {
  if (!rows.length) return null
  return <Collapsible title={`Quarantined overlays (${rows.length})`}>
    <Stack gap="xs">
      {rows.slice(0, 12).map((row, index) => <Stack key={index} gap="xs">
        <Text size="sm">{row.namespace} · {row.skill}</Text>
        <Code>{row.code}</Code><Text size="sm" muted>{row.message}</Text>
      </Stack>)}
      {overflow(rows.length, 12)}
    </Stack>
  </Collapsible>
}

export function GovernanceView({ data }: { data: Dashboard }) {
  const report = data.governance
  return <Card title="Governance">
    <Stack gap="sm">
      {data.governanceError && <Callout title="Governance refresh failed" tone="warning">
        <Text size="sm">{data.governanceError}</Text>
      </Callout>}
      {!report && !data.governanceError && <Text muted size="sm">Governance is unavailable on this server.</Text>}
      {report && <Stack gap="sm">
        <Summary report={report} />
        <SkillGroups skills={report.skills} />
        <Collisions rows={report.collisions} />
        <Quarantined rows={report.overlay.entries} />
      </Stack>}
    </Stack>
  </Card>
}
