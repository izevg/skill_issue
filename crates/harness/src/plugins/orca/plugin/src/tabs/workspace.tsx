import {
  Button, Callout, Card, CodeView, EmptyState, Input, List, ListItem, Select, Spinner, Stack, Text,
  type Tone
} from 'orca'
import { dot } from '../metrics/format'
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

export type SettingsForm = {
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
