import {
  atom, Badge, Box, Button, Callout, Card, CodeView, Collapsible, EmptyState, Grid, Heading, IconButton,
  Input, Progress, read, Row, Select, set, Spinner, Stack, Table, Text, type Press, type Tone
} from 'orca'
import { KpiTile } from '../metrics/cards'
import {
  dot, formatCompactCount, formatDurationMs, partitionSessionSkills, savingsRatio, savingsTone
} from '../metrics/format'
import { RateRing } from '../metrics/ring'
import type { Control, Dashboard, LookupHit, LookupResult, Session, Skill } from '../protocol'
import { FeedbackCallout, type Feedback, type Preview } from './workspace'

type SkillAction = (skill: Skill, action: Control['action'], enabled: boolean) => Promise<void>

const deliveryLabels: Record<string, { label: string; tone: Tone }> = {
  delivered: { label: 'Delivered', tone: 'success' },
  recommended: { label: 'Recommended', tone: 'accent' },
  load_requested: { label: 'Load requested', tone: 'accent' },
  discovered: { label: 'Discovered', tone: 'neutral' },
  eligible: { label: 'Eligible', tone: 'neutral' },
  unknown: { label: 'Unknown', tone: 'neutral' },
  stale: { label: 'Stale', tone: 'warning' }
}

function deliveryInfo(standing: string): { label: string; tone: Tone } {
  return deliveryLabels[standing] ?? { label: standing || 'Unknown', tone: 'neutral' }
}

function describeSession(session: Session): string {
  const identity = [session.harness, session.host.slice(0, 12), session.child].filter(Boolean).join(' / ')
  const timestamp = session.lastEvent === null ? '' : new Date(session.lastEvent).toLocaleString()
  return [identity, session.standing, timestamp].filter(Boolean).join(dot)
}

function SkillRow({ skill, disabled, onAction }: { skill: Skill; disabled: boolean; onAction: SkillAction }) {
  const status = deliveryInfo(skill.standing)
  const relevance = skill.probability === null ? null : Math.max(0, Math.min(100, Math.round(skill.probability / 100)))
  return (
    <Box background="card" border={skill.pinned ? 'accent' : true} radius="md" padding="sm" gap="xs">
      <Row gap="xs" justify="between" align="center" wrap>
        <Text weight="semibold" size="sm">{skill.id}</Text>
        <Row gap="xs" align="center" wrap>
          {skill.pinned && <Badge tone="accent">Pinned</Badge>}
          {skill.muted && <Badge tone="warning">Muted</Badge>}
          <Badge tone={status.tone}>{status.label}</Badge>
        </Row>
      </Row>
      {relevance !== null && <Progress label={`Relevance ${relevance}%`} value={relevance} />}
      {skill.reason ? <Text muted size="xs">{skill.reason}</Text> : null}
      <Row gap="xs" wrap>
        <Button size="sm" icon="book" disabled={disabled} onPress={() => onAction(skill, 'preview', false)}>Preview</Button>
        <Button size="sm" variant="outline" disabled={disabled} onPress={() => onAction(skill, 'pin', !skill.pinned)}>
          {skill.pinned ? 'Unpin' : 'Pin'}
        </Button>
        <Button size="sm" variant="outline" disabled={disabled} onPress={() => onAction(skill, 'mute', !skill.muted)}>
          {skill.muted ? 'Unmute' : 'Mute'}
        </Button>
      </Row>
    </Box>
  )
}

const inactiveSelection = atom('')

function AbstainedTable({ skills, view }: { skills: Skill[]; view: SessionView }) {
  const { selected, busy, refreshing, onAction } = view
  if (!selected || skills.length === 0) return null
  const rowKey = (skill: Skill) => JSON.stringify([selected.pk, selected.generation, skill.root, skill.id])
  const key = read(inactiveSelection)
  const current = skills.find(skill => rowKey(skill) === key)
  return (
    <Collapsible title={`Abstained / inactive (${skills.length})`} defaultOpen={false}
      description="Select a skill for its routing reason and actions.">
      <Table
        label="Abstained or inactive skills"
        maxHeight="md"
        selectionMode="single"
        selected={current ? [key] : []}
        onSelectionChange={({ keys }) => set(inactiveSelection, keys[0] ?? '')}
        columns={[
          { key: 'skill', label: 'Skill' },
          { key: 'match', label: 'Match', width: 'xs', align: 'end' },
          { key: 'state', label: 'State', width: 'sm' }
        ]}
        rows={skills.map(skill => ({
          key: rowKey(skill),
          cells: {
            skill: skill.id,
            match: skill.probability === null ? '-' : `${Math.round(skill.probability / 100)}%`,
            state: deliveryInfo(skill.standing).label
          }
        }))}
      />
      {current && <SkillRow skill={current} disabled={busy || refreshing} onAction={onAction} />}
    </Collapsible>
  )
}

function SessionPicker({ sessions, session, disabled, onPick }: {
  sessions: Session[]; session: Session | null; disabled: boolean; onPick: (key: string) => Promise<void>
}) {
  const choices = sessions.map((row, index) => ({ row, value: `session-${index}`, label: describeSession(row) }))
  const empty = { value: 'none', label: 'Select a session' }
  const value = choices.find(choice => choice.row === session)?.value ?? empty.value
  const options = choices.map(({ value, label }) => ({ value, label }))
  return <Select label="Session" options={[empty, ...options]} value={value} disabled={disabled}
    onChange={choice => onPick(choices.find(entry => entry.value === choice)?.row.key ?? '')} />
}

function activeSkillCount(counts: Session['counts']): number | null {
  if (counts.delivered === null && counts.load_requested === null) return null
  return (counts.delivered ?? 0) + (counts.load_requested ?? 0)
}

function SessionSavingsRing({ saved, baseline }: { saved: number | null; baseline: number | null }) {
  const ratio = savingsRatio(saved, baseline)
  if (ratio === null) return null
  const suffix = saved !== null && saved < 0 ? ' (overrun)' : ' baseline'
  return (
    <Row align="center" gap="sm">
      <RateRing fraction={ratio} tone={savingsTone(ratio)} />
      <Stack gap="xs">
        <Text size="xs" weight="semibold">Session savings</Text>
        <Text size="xs" muted>{`${formatCompactCount(saved)} of ${formatCompactCount(baseline)}${suffix}`}</Text>
      </Stack>
    </Row>
  )
}

function SessionDeliveryBreakdown({ counts }: { counts: Session['counts'] }) {
  if (!Object.values(counts).some(count => count !== null)) return null
  const parts = [
    `Delivered ${counts.delivered ?? '-'}`,
    `Recommended ${counts.recommended ?? '-'}`,
    `Load requested ${counts.load_requested ?? '-'}`,
    `Unknown ${counts.unknown ?? '-'}`,
    `Stale ${counts.stale ?? '-'}`
  ]
  return <Text size="xs" muted>{parts.join(dot)}</Text>
}

function positiveTone(value: number | null, tone: 'success' | 'accent'): Tone {
  return value !== null && value > 0 ? tone : 'neutral'
}

function savedTone(value: number | null): Tone {
  if (value === null || value === 0) return 'neutral'
  return value < 0 ? 'danger' : 'success'
}

function SessionSummary({ session }: { session: Session }) {
  const { counts, saved, standing } = session
  const baseline = session.baseline ?? null
  const activeCount = activeSkillCount(counts)
  return (
    <Box background="card" border radius="md" padding="sm" gap="xs">
      <Row gap="xs" justify="between" align="center" wrap>
        <Row gap="xs" align="center" wrap>
          <Text size="xs" muted>Phase</Text>
          <Badge tone="accent">{standing}</Badge>
        </Row>
        {saved !== null && (
          <Text size="xs" weight="semibold" tone={savedTone(saved)}>
            {`Saved ${formatCompactCount(saved)}`}
          </Text>
        )}
      </Row>
      <Grid columns={3} gap="xs">
        <KpiTile label="Active" value={formatCompactCount(activeCount)} tone={positiveTone(activeCount, 'success')} />
        <KpiTile label="Suggested" value={formatCompactCount(counts.recommended)} tone={positiveTone(counts.recommended, 'accent')} />
        <KpiTile label="Saved" value={formatCompactCount(saved)} tone={savedTone(saved)} />
      </Grid>
      <SessionSavingsRing saved={saved} baseline={baseline} />
      <SessionDeliveryBreakdown counts={counts} />
    </Box>
  )
}

function PreviewCard({ preview, close }: { preview: Preview; close: Press }) {
  const label = `Preview: ${preview.id}`
  const previewLimit = 16_384
  return (
    <Card>
      <Stack gap="sm">
        <Row justify="between" align="center" gap="xs" wrap>
          <Heading level={3}>{label}</Heading>
          <IconButton icon="close" label="Close" tooltip="Close preview" onPress={close} />
        </Row>
        <CodeView code={preview.content.slice(0, previewLimit)} label={label} language="markdown" maxHeight="md" wrap />
        {preview.content.length > previewLimit && <Text size="xs" muted>Preview shortened. Open the Web UI to read the rest.</Text>}
      </Stack>
    </Card>
  )
}

export type SessionView = {
  data: Dashboard
  selected: Session | null
  skills: Skill[]
  loading: boolean
  refreshing: boolean
  busy: boolean
  preview: Preview | null
  feedback: Feedback | null
  onPick: (key: string) => Promise<void>
  onAction: SkillAction
  onClose: Press
}

function SessionSkills({ view }: { view: SessionView }) {
  const { skills, loading, refreshing, busy, feedback, onAction } = view
  if (loading) return <Spinner label="Reading session skills…" />
  if (skills.length === 0 && !refreshing && !feedback?.error) return <Text muted size="sm">No skills tracked for this session.</Text>
  const { primary, abstained } = partitionSessionSkills(skills)
  return (
    <Stack gap="xs">
      {primary.length === 0 && abstained.length > 0 && (
        <Text muted size="xs">No active or recommended skills in this session.</Text>
      )}
      {primary.map(skill => (
        <SkillRow key={JSON.stringify([skill.root, skill.id])} skill={skill} disabled={busy || refreshing} onAction={onAction} />
      ))}
      <AbstainedTable skills={abstained} view={view} />
    </Stack>
  )
}

function SelectedSession({ view }: { view: SessionView }) {
  const { selected, preview, feedback, onClose } = view
  if (!selected) return null
  return (
    <Stack gap="sm">
      <SessionSummary session={selected} />
      {feedback && <FeedbackCallout feedback={feedback} title={feedback.error ? 'Skill request failed' : 'Skill updated'} />}
      {preview && <PreviewCard preview={preview} close={onClose} />}
      <SessionSkills view={view} />
    </Stack>
  )
}

export function SessionsView({ view }: { view: SessionView }) {
  const { data, selected, refreshing, busy, onPick } = view
  return (
    <Stack gap="sm">
      {data.sessions.length === 0
        ? <EmptyState icon="activity" title="No sessions in this worktree"
            description="Run a prompt in Codex, Claude, Antigravity, or Cursor in this worktree. Tracked skills and token savings appear here automatically." />
        : <Stack gap="sm">
            <SessionPicker sessions={data.sessions} session={selected} disabled={refreshing || busy} onPick={onPick} />
            <SelectedSession view={view} />
          </Stack>}
      {data.worktrees.length > 1 && (
        <Collapsible title={`Other worktrees (${data.worktrees.length - 1})`} defaultOpen={false}>
          <Stack gap="xs">
            {data.worktrees.slice(1).map((entry, index) => <Text key={index} muted size="xs">{entry}</Text>)}
          </Stack>
        </Collapsible>
      )}
    </Stack>
  )
}

export type ProbeState = {
  query: string
  busy: boolean
  error: string
  result: LookupResult | null
  onQuery: (value: string) => void
  onRun: () => Promise<void>
}

function tierTone(tier: string | null): Tone {
  if (tier === 'required') return 'success'
  if (tier === 'recommended') return 'accent'
  return 'neutral'
}

function LookupHitRow({ hit }: { hit: LookupHit }) {
  const pct = hit.probability === null ? null : Math.max(0, Math.min(100, Math.round(hit.probability / 100)))
  return (
    <Box background="card" border radius="md" padding="xs" gap="xs">
      <Row justify="between" align="center" gap="xs" wrap>
        <Text weight="semibold" size="sm">{hit.id}</Text>
        {hit.tier && <Badge tone={tierTone(hit.tier)}>{hit.tier}</Badge>}
      </Row>
      {pct !== null && <Progress label={`Score ${pct}%`} value={pct} />}
      {hit.description ? <Text size="xs" muted>{hit.description}</Text> : null}
    </Box>
  )
}

function LookupSummary({ result }: { result: LookupResult }) {
  return (
    <Stack gap="xs">
      <Row gap="xs" wrap>
        <Badge tone="accent">{result.ranker}</Badge>
        <Badge tone="neutral">{result.mode}</Badge>
        {result.latencyMs !== null && <Badge tone="neutral">{formatDurationMs(result.latencyMs)}</Badge>}
      </Row>
      {result.hits.length === 0
        ? <EmptyState icon="search" title="No skills matched"
            description="Try naming the domain, language, or task to test live routing quality." />
        : result.hits.map(hit => <LookupHitRow key={`${hit.root}/${hit.id}`} hit={hit} />)}
    </Stack>
  )
}

export function TestView({ probe }: { probe: ProbeState }) {
  const disabled = probe.busy || !probe.query.trim()
  return (
    <Stack gap="sm">
      <Card title="Test skill routing" description="Score a prompt against the live SystemOne scorer and local skill index.">
        <Stack gap="sm">
          <Input label="Prompt" placeholder="e.g. smooth CSS transitions and animated SVG icons"
            value={probe.query} disabled={probe.busy} onChange={probe.onQuery} onSubmit={() => probe.onRun()} />
          <Button icon="search" disabled={disabled} onPress={probe.onRun}>Score prompt</Button>
          {probe.busy && <Spinner label="Scoring prompt…" />}
          {probe.error ? <Callout tone="warning" title="Routing test failed"><Text>{probe.error}</Text></Callout> : null}
        </Stack>
      </Card>
      {probe.result && <LookupSummary result={probe.result} />}
    </Stack>
  )
}
