import {
  Badge, Button, Callout, Card, CodeView, EmptyState, Heading, Input, List, ListItem, RelativeTime, Row,
  Select, Spinner, Stack, Text, Toolbar, type OrcaNode, type Press, type Tone
} from 'orca'
import { ScorerBadge } from '../metrics/cards'
import { clampPastTimestamp, dot } from '../metrics/format'
import type { Dashboard } from '../protocol'

export type Feedback = { text: string; error: boolean }
export type Preview = { id: string; content: string }

const harnessOptions = ['antigravity', 'claude', 'codex', 'cursor', 'hermes', 'kimi', 'openclaw',
  'opencode', 'pi', 'qoder', 'zcode'].map(value => ({ value, label: value }))
const setupOptions = [{ value: 'suggest', label: 'Suggest hook setup' }, { value: 'off', label: 'Off' }]

export function FeedbackCallout({ feedback, title, tone = 'neutral' }: {
  feedback: Feedback; title: string; tone?: Tone
}) {
  return <Callout title={title} tone={feedback.error ? 'warning' : tone}><Text>{feedback.text}</Text></Callout>
}

export function Diagnostics({ busy, report }: { busy: boolean; report: Feedback | null }) {
  return (
    <Card title="Diagnostics">
      <Stack gap="sm">
        {!busy && !report && <Text muted size="xs">Run doctor to check the local setup.</Text>}
        {busy && <Spinner label="Running doctor…" />}
        {report?.error && <FeedbackCallout feedback={report} title="Doctor failed" />}
        {report && !report.error && <CodeView code={report.text} label="Doctor report" maxHeight="md" wrap />}
      </Stack>
    </Card>
  )
}

export type HeaderProps = {
  data: Dashboard | null
  refreshing: boolean
  doctorBusy: boolean
  failure: string
  refreshedAt: number | null
  webError: string
  onRefresh: () => Promise<void>
  onDoctor: () => Promise<void>
  onWebUi: (url: string) => Promise<void>
  onBack: () => Promise<void>
}

function HeaderActions({ props, sibling }: { props: HeaderProps; sibling: boolean }) {
  const remote = props.data?.remote === true
  const url = remote ? undefined : props.data?.uiUrl || undefined
  const tip = remote
    ? 'Web UI is only available for local worktrees.'
    : url
      ? 'Open the auto-authenticated Web UI in your browser'
      : 'Connect the dashboard to open the Web UI'
  return (
    <Toolbar label="Panel actions" gap="xs">
      <Button icon="refresh" size="sm" variant="outline" disabled={props.refreshing}
        tooltip={props.failure || undefined} onPress={props.onRefresh}>Refresh</Button>
      <Button icon="activity" size="sm" variant="outline" disabled={props.doctorBusy}
        onPress={props.onDoctor}>Run doctor</Button>
      <Button icon="open-external" size="sm" variant="outline" disabled={!url} tooltip={tip}
        onPress={url ? () => props.onWebUi(url) : undefined}>Web UI</Button>
      {sibling && <Button icon="branch" size="sm" variant="outline" disabled={props.refreshing}
        onPress={props.onBack}>Back to focused</Button>}
    </Toolbar>
  )
}

function RefreshStatus({ refreshing, at }: { refreshing: boolean; at: number | null }) {
  if (refreshing) return <Spinner label="Refreshing status…" />
  if (at !== null) {
    return <Text size="sm" muted>Updated <RelativeTime at={clampPastTimestamp(at)} format="short" muted /></Text>
  }
  return null
}

function HeaderTitle({ data, sibling }: { data: Dashboard | null; sibling: boolean }) {
  return (
    <Row justify="between" align="center" gap="xs" wrap>
      <Row align="center" gap="xs" wrap>
        <Heading level={2}>{data?.name ?? 'skill-issue'}</Heading>
        {data?.hostLabel && <Badge tone="neutral">{data.hostLabel}</Badge>}
        {sibling && <Badge tone="accent">Sibling</Badge>}
      </Row>
      {data && !data.remoteNotice && <ScorerBadge circuit={data.healthInfo.circuitBreaker} />}
    </Row>
  )
}

export function PanelHeader({ props }: { props: HeaderProps }) {
  const { data } = props
  const sibling = Boolean(data?.focusedWorkspaceId && data.workspaceId !== data.focusedWorkspaceId)
  return (
    <Stack gap="sm">
      <HeaderTitle data={data} sibling={sibling} />
      <HeaderActions props={props} sibling={sibling} />
      <RefreshStatus refreshing={props.refreshing} at={props.refreshedAt} />
      {props.webError ? <Callout title="Web UI could not open" tone="warning"><Text>{props.webError}</Text></Callout> : null}
    </Stack>
  )
}

export function OfflineCallout({ error }: { error: string }) {
  return (
    <Callout tone="warning" title="Dashboard offline">
      <Stack gap="sm">
        <Text>Run skill-issue ui in a terminal, then press Refresh.</Text>
        <Text muted size="sm">{error}</Text>
      </Stack>
    </Callout>
  )
}

export function EmptyPanelBody({ error, refreshing, diagnostics }: {
  error: string; refreshing: boolean; diagnostics: OrcaNode | null
}) {
  return (
    <>
      {error ? <OfflineCallout error={error} /> : null}
      {!error && !refreshing && <Text muted>Focus a local worktree.</Text>}
      {diagnostics}
    </>
  )
}

export function LoadedPanelBody({ notice, onOpenSettings, tabs }: {
  notice?: string; onOpenSettings: Press; tabs: OrcaNode
}) {
  return (
    <>
      {notice ? <RemoteNoticeCallout notice={notice} onOpenSettings={onOpenSettings} /> : null}
      {tabs}
    </>
  )
}

export function RemoteNoticeCallout({ notice, onOpenSettings }: { notice: string; onOpenSettings: Press }) {
  return (
    <Callout tone="warning" title="Remote worktree unavailable">
      <Stack gap="sm">
        <Text>{notice}</Text>
        <Text muted size="sm">Open Settings to configure WSL distribution or Remote hosts (SSH mapping).</Text>
        <Row gap="xs">
          <Button size="sm" variant="outline" onPress={onOpenSettings}>Open Settings</Button>
        </Row>
      </Stack>
    </Callout>
  )
}

export type SettingsForm = {
  harness: string
  binary: string
  setup: 'suggest' | 'off'
  wslDistro: string
  remoteHosts: string
  wslError: string | null
  remoteHostsError: string | null
  planning: boolean
  saving: boolean
  plan: Feedback | null
  saved: Feedback | null
  onHarness: (value: string) => void
  onBinary: (value: string) => void
  onSetup: (value: string) => void
  onWslDistro: (value: string) => void
  onRemoteHosts: (value: string) => void
  onPlan: () => Promise<void>
  onSave: () => Promise<void>
}

function SetupCard({ form }: { form: SettingsForm }) {
  return (
    <Card title="Project Hook Setup">
      <Stack gap="sm">
        <Select label="Setup harness" options={harnessOptions} value={form.harness} disabled={form.planning} onChange={form.onHarness} />
        <Button disabled={form.planning} onPress={form.onPlan}>Plan project setup</Button>
        {form.planning && <Spinner label="Planning hook setup…" />}
        {form.plan && <FeedbackCallout feedback={form.plan} title={form.plan.error ? 'Setup plan failed' : 'Review the setup plan'} />}
      </Stack>
    </Card>
  )
}

function SettingsCard({ form }: { form: SettingsForm }) {
  return (
    <Card title="Plugin Settings">
      <Stack gap="sm">
        <Input label="skill-issue executable" value={form.binary} disabled={form.saving} onChange={form.onBinary} />
        <Select label="Before local agent launch" options={setupOptions} value={form.setup} disabled={form.saving} onChange={form.onSetup} />
        <Input label="WSL distribution (paired server)" placeholder="Ubuntu or hostId=Ubuntu"
          value={form.wslDistro} invalid={form.wslError !== null} disabled={form.saving} onChange={form.onWslDistro} />
        {form.wslError !== null && (
          <Callout tone="warning" title="Invalid WSL distribution"><Text>{form.wslError}</Text></Callout>
        )}
        <Input label="Remote hosts (SSH mapping)" placeholder="ssh:mybox=dev@mybox.internal"
          value={form.remoteHosts} invalid={form.remoteHostsError !== null} disabled={form.saving} onChange={form.onRemoteHosts} />
        {form.remoteHostsError !== null && (
          <Callout tone="warning" title="Invalid remote hosts"><Text>{form.remoteHostsError}</Text></Callout>
        )}
        <Button disabled={form.saving} onPress={form.onSave}>Save settings</Button>
        {form.saving && <Spinner label="Saving settings…" />}
        {form.saved && (form.saved.error
          ? <FeedbackCallout feedback={form.saved} title="Settings could not be loaded or saved" />
          : <Callout tone="success" title={form.saved.text} />)}
      </Stack>
    </Card>
  )
}

export function SettingsView({ form }: { form: SettingsForm }) {
  return (
    <Stack gap="sm">
      <SetupCard form={form} />
      <SettingsCard form={form} />
    </Stack>
  )
}

export function WorktreesView({ data, onSelect }: { data: Dashboard; onSelect: (workspaceId: string) => Promise<void> }) {
  const items = data.worktreeItems ?? []
  if (items.length === 0) {
    return <EmptyState icon="branch" title="No worktrees reported"
      description="Sibling worktrees in the focused project appear here for one-click inspection." />
  }
  return (
    <Stack gap="sm">
      <List label="Project worktrees">
        {items.map(item => {
          const count = `${item.sessionCount} ${item.sessionCount === 1 ? 'session' : 'sessions'}`
          const detail = item.focused ? `${count}${dot}Focused` : count
          return <ListItem key={item.id} title={item.name} description={detail} icon="branch"
            current={item.id === data.workspaceId} onPress={() => onSelect(item.id)} />
        })}
      </List>
    </Stack>
  )
}
