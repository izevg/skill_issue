import {
  Badge, Button, Callout, Card, Code, CodeView, Collapsible, EmptyState, Grid, Heading, IconButton,
  Input, List, ListItem, Progress, Row, Select, Separator, Spinner, Stack, Text,
  type OrcaNode, type Press, type Tone
} from 'orca'
import type { Control, Dashboard, LookupHit, LookupResult, Session, Skill } from './protocol'
import { GovernanceView } from './governance/health'

export type Feedback = { text: string; error: boolean }
export type Preview = { id: string; content: string }
type SkillAction = (skill: Skill, action: Control['action'], enabled: boolean) => Promise<void>

const deliveryLabels: Record<string, { label: string; tone: Tone }> = {
  delivered: { label: 'Delivered', tone: 'success' },
  recommended: { label: 'Recommended', tone: 'accent' },
  load_requested: { label: 'Load requested', tone: 'accent' },
  unknown: { label: 'Unknown', tone: 'neutral' },
  stale: { label: 'Stale', tone: 'warning' }
}

type CircuitStatus = { tone: Tone; header: string; health: string }

const circuitStatus = new Map<string, CircuitStatus>([
  ['closed', { tone: 'success', header: 'Scorer OK', health: 'Closed' }],
  ['open', { tone: 'danger', header: 'Circuit open', health: 'Open' }],
  ['half_open', { tone: 'warning', header: 'Scorer degraded', health: 'Half-open' }]
])
const unavailableCircuit: CircuitStatus = { tone: 'neutral', header: 'Scorer unavailable', health: 'Unavailable' }
const harnessOptions = ['antigravity', 'claude', 'codex', 'cursor', 'hermes', 'kimi', 'openclaw',
  'opencode', 'pi', 'qoder', 'zcode'].map(value => ({ value, label: value }))
const setupOptions = [{ value: 'suggest', label: 'Suggest hook setup' }, { value: 'off', label: 'Off' }]

export function ScorerBadge({ circuit }: { circuit: string }) {
  const status = circuitStatus.get(circuit) ?? unavailableCircuit
  return <Badge tone={status.tone}>{status.header}</Badge>
}

function describeSession(session: Session): string {
  const identity = [session.harness, session.host.slice(0, 12), session.child].filter(Boolean).join(' / ')
  const timestamp = session.lastEvent === null ? '' : new Date(session.lastEvent).toLocaleString()
  return [identity, session.standing, timestamp].filter(Boolean).join(' · ')
}

function SkillCard({ skill, disabled, onAction }: { skill: Skill; disabled: boolean; onAction: SkillAction }) {
  const status = deliveryLabels[skill.standing] ?? deliveryLabels.unknown
  const relevance = skill.probability === null ? null : Math.max(0, Math.min(100, skill.probability / 100))
  return <Card>
    <Stack gap="sm">
      <Row gap="xs" justify="between" align="center" wrap>
        <Heading level={3}>{skill.id}</Heading>
        <Badge tone={status.tone}>{status.label}</Badge>
      </Row>
      {relevance !== null && <Progress label={`Relevance ${relevance}%`} value={relevance} />}
      {skill.reason ? <Text muted size="sm">{skill.reason}</Text> : null}
      <Row gap="xs" wrap>
        <Button size="sm" icon="book" disabled={disabled} onPress={() => onAction(skill, 'preview', false)}>Preview</Button>
        <Button size="sm" variant="outline" disabled={disabled} onPress={() => onAction(skill, 'pin', !skill.pinned)}>
          {skill.pinned ? 'Unpin' : 'Pin'}
        </Button>
        <Button size="sm" variant="outline" disabled={disabled} onPress={() => onAction(skill, 'mute', !skill.muted)}>
          {skill.muted ? 'Unmute' : 'Mute'}
        </Button>
      </Row>
    </Stack>
  </Card>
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

function SessionSummary({ session }: { session: Session }) {
  const { counts, saved, standing } = session
  return <Card>
    <Stack gap="xs">
      <Row gap="xs" align="center" wrap>
        <Text size="sm" muted>Phase</Text>
        <Badge tone="accent">{standing}</Badge>
      </Row>
      {Object.values(counts).some(count => count !== null) && <Text size="sm">
        {`Delivered ${counts.delivered ?? '-'} · Recommended ${counts.recommended ?? '-'} · Load requested ${counts.load_requested ?? '-'} · Unknown ${counts.unknown ?? '-'} · Stale ${counts.stale ?? '-'}`}
      </Text>}
      {saved !== null && <Text weight="medium">Session tokens saved: {saved}</Text>}
    </Stack>
  </Card>
}

function PreviewCard({ preview, close }: { preview: Preview; close: Press }) {
  const label = `Preview: ${preview.id}`
  const previewLimit = 16_384
  return <Card>
    <Stack gap="sm">
      <Row justify="between" align="center" gap="xs" wrap>
        <Heading level={3}>{label}</Heading>
        <IconButton icon="close" label="Close" tooltip="Close preview" onPress={close} />
      </Row>
      <CodeView code={preview.content.slice(0, previewLimit)} label={label} language="markdown" maxHeight="md" wrap />
      {preview.content.length > previewLimit && <Text size="sm" muted>Preview shortened. Open the Web UI to read the rest.</Text>}
    </Stack>
  </Card>
}

type SessionView = {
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
  if (skills.length === 0 && !refreshing && !feedback?.error) return <Text muted>No skills tracked for this session.</Text>
  return <Stack gap="sm">
    {skills.map(skill => <SkillCard key={JSON.stringify([skill.root, skill.id])}
      skill={skill} disabled={busy || refreshing} onAction={onAction} />)}
  </Stack>
}

function SelectedSession({ view }: { view: SessionView }) {
  const { selected, preview, feedback, onClose } = view
  if (!selected) return null
  return <Stack gap="sm">
    <SessionSummary session={selected} />
    {feedback && <FeedbackCallout feedback={feedback} title={feedback.error ? 'Skill request failed' : 'Skill updated'} />}
    {preview && <PreviewCard preview={preview} close={onClose} />}
    <SessionSkills view={view} />
  </Stack>
}

export function SessionsView({ view }: { view: SessionView }) {
  const { data, selected, refreshing, busy, onPick } = view
  return <Stack gap="md">
    {data.sessions.length === 0
      ? <EmptyState icon="activity" title="No sessions in this worktree"
          description="Run a prompt in Codex, Claude, Antigravity, or Cursor in this worktree. Tracked skills and token savings appear here automatically." />
      : <Stack gap="sm">
          <SessionPicker sessions={data.sessions} session={selected} disabled={refreshing || busy} onPick={onPick} />
          <SelectedSession view={view} />
        </Stack>}
    {data.worktrees.length > 1 && <Collapsible title="Other worktrees">
      <Stack gap="xs">
        {data.worktrees.slice(1).map((entry, index) => <Text key={index} muted size="sm">{entry}</Text>)}
      </Stack>
    </Collapsible>}
  </Stack>
}

function Stat({ label, children }: { label: string; children: OrcaNode }) {
  return <Stack gap="xs">
    <Text size="sm" muted>{label}</Text>
    <Row align="start" wrap>{children}</Row>
  </Stack>
}

function IndexStats({ info }: { info: Dashboard['healthInfo'] }) {
  const { indexedSkills, issueCount, circuitBreaker, modelPin, p50Ms, p95Ms } = info
  const status = circuitStatus.get(circuitBreaker) ?? unavailableCircuit
  return <Grid columns={2} minItemWidth="xs" gap="sm">
    <Stat label="Indexed skills"><Text weight="medium">{indexedSkills ?? '-'}</Text></Stat>
    <Stat label="Library issues"><IssueCount count={issueCount} /></Stat>
    <Stat label="Circuit breaker">
      <Badge tone={status.tone}>{status.health}</Badge>
    </Stat>
    <Stat label="Model pin">{modelPin ? <Code>{modelPin}</Code> : <Text>Unavailable</Text>}</Stat>
    <LatencyStat p50={p50Ms} p95={p95Ms} />
  </Grid>
}

function IssueCount({ count }: { count: number | null }) {
  if (count !== null && count > 0) return <Badge tone="warning">{count}</Badge>
  return <Text>{count ?? '-'}</Text>
}

function LatencyStat({ p50, p95 }: { p50: number | null; p95: number | null }) {
  if (p50 === null && p95 === null) return null
  return <Stat label="Latency (p50 / p95)"><Text>{p50 ?? '-'} / {p95 ?? '-'} ms</Text></Stat>
}

function TokenTotals({ stats }: { stats: Dashboard['tokenStats'] }) {
  const session = [
    { label: 'Saved tokens', value: stats.saved },
    { label: 'Baseline tokens', value: stats.baseline },
    { label: 'Recommendation tokens', value: stats.recommendations },
    { label: 'Loaded skill tokens', value: stats.loads }
  ].filter(stat => stat.value !== null)
  return <Stack gap="sm">
    {session.length === 0 && <Text muted size="sm">No completed session accounting yet</Text>}
    {(session.length > 0 || stats.scorer !== null) && <Grid columns={2} minItemWidth="xs" gap="sm">
      {session.map(stat => <Stat key={stat.label} label={stat.label}><Text>{stat.value}</Text></Stat>)}
      {stats.scorer !== null && <Stat label="Scorer tokens"><Text>{stats.scorer}</Text></Stat>}
    </Grid>}
  </Stack>
}

export function HealthView({ data, diagnostics }: { data: Dashboard; diagnostics: OrcaNode }) {
  return <Stack gap="md">
    <GovernanceView data={data} />
    <Card title="Index & Scorer">
      <Stack gap="sm">
        <IndexStats info={data.healthInfo} />
        <Separator />
        <TokenTotals stats={data.tokenStats} />
      </Stack>
    </Card>
    {diagnostics}
  </Stack>
}

export function Diagnostics({ busy, report }: { busy: boolean; report: Feedback | null }) {
  return <Card title="Diagnostics">
    <Stack gap="sm">
      {!busy && !report && <Text muted size="sm">Run doctor to check the local setup.</Text>}
      {busy && <Spinner label="Running doctor…" />}
      {report?.error && <FeedbackCallout feedback={report} title="Doctor failed" />}
      {report && !report.error && <CodeView code={report.text} label="Doctor report" maxHeight="md" wrap />}
    </Stack>
  </Card>
}

function FeedbackCallout({ feedback, title, tone = 'neutral' }: { feedback: Feedback; title: string; tone?: Tone }) {
  return <Callout title={title} tone={feedback.error ? 'warning' : tone}><Text>{feedback.text}</Text></Callout>
}

type SettingsForm = {
  harness: string
  binary: string
  setup: 'suggest' | 'off'
  planning: boolean
  saving: boolean
  plan: Feedback | null
  saved: Feedback | null
  onHarness: (value: string) => void
  onBinary: (value: string) => void
  onSetup: (value: string) => void
  onPlan: () => Promise<void>
  onSave: () => Promise<void>
}

function SetupCard({ form }: { form: SettingsForm }) {
  return <Card title="Project Hook Setup">
    <Stack gap="sm">
      <Select label="Setup harness" options={harnessOptions} value={form.harness} disabled={form.planning} onChange={form.onHarness} />
      <Button disabled={form.planning} onPress={form.onPlan}>Plan project setup</Button>
      {form.planning && <Spinner label="Planning hook setup…" />}
      {form.plan && <FeedbackCallout feedback={form.plan} title={form.plan.error ? 'Setup plan failed' : 'Review the setup plan'} />}
    </Stack>
  </Card>
}

function SettingsCard({ form }: { form: SettingsForm }) {
  return <Card title="Plugin Settings">
    <Stack gap="sm">
      <Input label="skill-issue executable" value={form.binary} disabled={form.saving} onChange={form.onBinary} />
      <Select label="Before local agent launch" options={setupOptions} value={form.setup} disabled={form.saving} onChange={form.onSetup} />
      <Button disabled={form.saving} onPress={form.onSave}>Save settings</Button>
      {form.saving && <Spinner label="Saving settings…" />}
      {form.saved && (form.saved.error
        ? <FeedbackCallout feedback={form.saved} title="Settings could not be loaded or saved" />
        : <Callout tone="success" title={form.saved.text} />)}
    </Stack>
  </Card>
}

export function SettingsView({ form }: { form: SettingsForm }) {
  return <Stack gap="md">
    <SetupCard form={form} />
    <SettingsCard form={form} />
  </Stack>
}

export function WorktreesView({ data, onSelect }: { data: Dashboard; onSelect: (workspaceId: string) => Promise<void> }) {
  const items = data.worktreeItems ?? []
  if (items.length === 0) {
    return <EmptyState icon="branch" title="No worktrees reported"
      description="Sibling worktrees in the focused project appear here for one-click inspection." />
  }
  return <Stack gap="sm">
    <List label="Project worktrees">
      {items.map(item => {
        const count = `${item.sessionCount} ${item.sessionCount === 1 ? 'session' : 'sessions'}`
        const detail = item.focused ? `${count} · Focused` : count
        return <ListItem key={item.id} title={item.name} description={detail} icon="branch"
          current={item.id === data.workspaceId} onPress={() => onSelect(item.id)} />
      })}
    </List>
  </Stack>
}

type ProbeState = {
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

function LookupHitCard({ hit }: { hit: LookupHit }) {
  const pct = hit.probability === null ? null : Math.max(0, Math.min(100, Math.round(hit.probability / 100)))
  return <Card>
    <Stack gap="xs">
      <Row justify="between" align="center" gap="xs" wrap>
        <Heading level={3}>{hit.id}</Heading>
        {hit.tier && <Badge tone={tierTone(hit.tier)}>{hit.tier}</Badge>}
      </Row>
      {pct !== null && <Progress label={`Score ${pct}%`} value={pct} />}
      {hit.description ? <Text size="sm" muted>{hit.description}</Text> : null}
    </Stack>
  </Card>
}

function LookupSummary({ result }: { result: LookupResult }) {
  return <Stack gap="sm">
    <Row gap="xs" wrap>
      <Badge tone="accent">{result.ranker}</Badge>
      <Badge tone="neutral">{result.mode}</Badge>
      {result.latencyMs !== null && <Badge tone="neutral">{`${result.latencyMs} ms`}</Badge>}
    </Row>
    {result.hits.length === 0
      ? <EmptyState icon="search" title="No skills matched"
          description="Try naming the domain, language, or task to test live routing quality." />
      : result.hits.map(hit => <LookupHitCard key={`${hit.root}/${hit.id}`} hit={hit} />)}
  </Stack>
}

export function TestView({ probe }: { probe: ProbeState }) {
  const disabled = probe.busy || !probe.query.trim()
  return <Stack gap="md">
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
}
