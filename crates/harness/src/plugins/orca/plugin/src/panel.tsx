import {
  atom, Button, Callout, Heading, plugin, read, RelativeTime, Row, set, shell, Spinner, Stack,
  Tab, Tabs, Text, Toolbar, type Atom, type PanelContext
} from 'orca'
import {
  controlTarget, dashboardFromWorker, errorMessage, preferredKey, selectedSession, type Control, type Dashboard, type Skill
} from './protocol'
import { Diagnostics, HealthView, ScorerBadge, SessionsView, SettingsView, type Feedback, type Preview } from './views'

const dashboard = atom<Dashboard | null>(null)
const selection = atom('')
const skills = atom<Skill[]>([])
const failure = atom('')
const refreshing = atom(true)
const refreshedAt = atom<number | null>(null)
const sessionLoading = atom(false)
const skillBusy = atom(false)
const skillFeedback = atom<Feedback | null>(null)
const preview = atom<Preview | null>(null)
const doctorBusy = atom(false)
const doctorReport = atom<Feedback | null>(null)
const planBusy = atom(false)
const planReport = atom<Feedback | null>(null)
const saving = atom(false)
const settingsFeedback = atom<Feedback | null>(null)
const binary = atom('skill-issue')
const setupMode = atom<'suggest' | 'off'>('suggest')
const harness = atom('codex')
const tab = atom('sessions')
const webFailure = atom('')
let revision = 0
let focusRevision = 0

function clearSelection() {
  set(selection, '')
  set(skills, [])
  set(preview, null)
  set(skillFeedback, null)
}

function resetFocus() {
  focusRevision += 1
  set(dashboard, null)
  set(refreshedAt, null)
  set(failure, '')
  set(webFailure, '')
  set(planReport, null)
  set(doctorReport, null)
  set(tab, 'sessions')
  clearSelection()
}

async function loadSession(data: Dashboard, key: string, request: number) {
  if (!key) return
  try {
    const rows = await plugin.request('skill-issue.session', { workspaceId: data.workspaceId, key })
    if (request === revision) {
      set(skills, rows)
      if (read(skillFeedback)?.error) set(skillFeedback, null)
    }
  } catch (error) {
    if (request === revision) set(skillFeedback, { text: errorMessage(error), error: true })
  }
}

async function loadDashboard(key: string, workspace: string | undefined, request: number) {
  const data = dashboardFromWorker(await plugin.request('skill-issue.dashboard'))
  if (request !== revision) return
  const remembered = data?.workspaceId === workspace ? key : ''
  const next = data ? preferredKey(data.sessions, remembered) : ''
  if (!next || next !== key || data?.workspaceId !== workspace) clearSelection()
  set(dashboard, data)
  set(selection, next)
  set(failure, '')
  if (!data) {
    set(refreshedAt, null)
    return
  }
  await loadSession(data, next, request)
  if (request === revision) set(refreshedAt, Date.now())
}

async function refresh(focusChanged = false) {
  const request = ++revision
  if (focusChanged) resetFocus()
  set(refreshing, true)
  set(sessionLoading, false)
  set(webFailure, '')
  try {
    await loadDashboard(read(selection), read(dashboard)?.workspaceId, request)
  } catch (error) {
    if (request !== revision) return
    clearSelection()
    set(dashboard, null)
    set(failure, errorMessage(error))
    set(refreshedAt, null)
  } finally {
    if (request === revision) set(refreshing, false)
  }
}

async function pick(key: string) {
  const data = read(dashboard)
  if (!data || read(refreshing)) return
  const request = ++revision
  clearSelection()
  set(selection, key)
  set(sessionLoading, Boolean(key))
  try {
    await loadSession(data, key, request)
  } finally {
    if (request === revision) set(sessionLoading, false)
  }
}

async function runFeedback(
  busy: Atom<boolean>, feedback: Atom<Feedback | null>, run: () => Promise<string>, stillCurrent = () => true
) {
  if (read(busy)) return
  set(busy, true)
  set(feedback, null)
  try {
    const result = await run()
    if (stillCurrent()) set(feedback, { text: result, error: false })
  } catch (error) {
    if (stillCurrent()) set(feedback, { text: errorMessage(error), error: true })
  } finally {
    set(busy, false)
  }
}

function skillTarget() {
  const disabled = read(skillBusy) || read(refreshing) || read(sessionLoading)
  return controlTarget(read(dashboard), read(selection), disabled)
}

async function finishSkillAction(id: string, operation: Control['action'], result: string, stillCurrent: () => boolean) {
  if (operation === 'preview') {
    set(preview, { id, content: result })
    return
  }
  await refresh()
  if (stillCurrent() && !read(skillFeedback)?.error) set(skillFeedback, { text: result, error: false })
}

async function control(skill: Skill, operation: Control['action'], enabled: boolean) {
  const target = skillTarget()
  if (!target) return
  const focus = focusRevision
  const stillCurrent = () => focus === focusRevision && read(selection) === target.key &&
    read(dashboard)?.workspaceId === target.workspaceId
  set(skillBusy, true)
  set(skillFeedback, null)
  try {
    const result = await plugin.request('skill-issue.control', {
      ...target, root: skill.root, skill: skill.id, action: operation, enabled
    })
    if (stillCurrent()) await finishSkillAction(skill.id, operation, result, stillCurrent)
  } catch (error) {
    if (stillCurrent()) set(skillFeedback, { text: errorMessage(error), error: true })
  } finally {
    set(skillBusy, false)
  }
}

export function setup(ctx: PanelContext) {
  ctx.subscriptions.push(plugin.on('skill-issue.changed', ({ focusChanged }) => refresh(focusChanged)))
  refresh(true)
  plugin.request('skill-issue.settings').then(config => {
    set(binary, config.binary)
    set(setupMode, config.setup)
  }).catch(error => set(settingsFeedback, { text: errorMessage(error), error: true }))
}

function runDoctor() {
  set(tab, 'health')
  const focus = focusRevision
  return runFeedback(doctorBusy, doctorReport, () => plugin.request('skill-issue.doctor'), () => focus === focusRevision)
}

function planSetup() {
  const focus = focusRevision
  return runFeedback(planBusy, planReport, () => plugin.request('skill-issue.setup', { harness: read(harness) }),
    () => focus === focusRevision)
}

function saveSettings() {
  return runFeedback(saving, settingsFeedback, async () => {
    const saved = await plugin.request('skill-issue.configure', { binary: read(binary), setup: read(setupMode) })
    set(binary, saved.binary)
    set(setupMode, saved.setup)
    return 'Settings saved.'
  })
}

async function openWebUi(url: string) {
  set(webFailure, '')
  try {
    const result = await shell.openExternal(url)
    if (!result.opened && result.reason !== 'cancelled') set(webFailure, `Open ${url} in your browser.`)
  } catch (error) {
    set(webFailure, `Open ${url} in your browser. ${errorMessage(error)}`)
  }
}

function RefreshButton({ primary = false }: { primary?: boolean }) {
  return <Button icon="refresh" size="sm" variant={primary ? 'solid' : 'outline'} tone={primary ? 'accent' : 'neutral'}
    disabled={read(refreshing)} onPress={() => refresh()}>Refresh</Button>
}

function DoctorButton() {
  return <Button icon="activity" size="sm" variant="outline" disabled={read(doctorBusy)} onPress={runDoctor}>Run doctor</Button>
}

function QuickActions({ primary = false }: { primary?: boolean }) {
  return <Row gap="xs" wrap><RefreshButton primary={primary} /><DoctorButton /></Row>
}

function Header({ data }: { data: Dashboard | null }) {
  const at = read(refreshedAt)
  const url = data?.uiUrl
  return <Stack gap="sm">
    <Row justify="between" align="center" gap="xs" wrap>
      <Heading level={2}>{data?.name ?? 'skill-issue'}</Heading>
      {data && <ScorerBadge circuit={data.healthInfo.circuitBreaker} />}
    </Row>
    <Toolbar label="Panel actions" gap="xs">
      <RefreshButton />
      <DoctorButton />
      <Button icon="open-external" size="sm" variant="outline" disabled={!url}
        tooltip={url ? 'Open the dashboard in your browser' : 'Connect the dashboard to open the Web UI'}
        onPress={url ? () => openWebUi(url) : undefined}>Web UI</Button>
    </Toolbar>
    <RefreshStatus at={at} />
    {read(webFailure) && <Callout title="Web UI could not open" tone="warning"><Text>{read(webFailure)}</Text></Callout>}
  </Stack>
}

function RefreshStatus({ at }: { at: number | null }) {
  if (read(refreshing)) return <Spinner label="Refreshing status…" />
  if (at !== null) return <Text size="sm" muted>Updated <RelativeTime at={at} format="short" muted /></Text>
  return null
}

function DashboardTabs({ data }: { data: Dashboard }) {
  return <Tabs label="Dashboard views" value={read(tab)} onChange={value => set(tab, value)}>
    <Tab value="sessions" label="Sessions" icon="layers">
      <SessionsView view={{
        data, selected: selectedSession(data.sessions, read(selection)), skills: read(skills), loading: read(sessionLoading),
        refreshing: read(refreshing), busy: read(skillBusy), preview: read(preview), feedback: read(skillFeedback),
        actions: <QuickActions />, onPick: pick, onAction: control, onClose: () => set(preview, null)
      }} />
    </Tab>
    <Tab value="health" label="Health" icon="gauge">
      <HealthView data={data} diagnostics={<DoctorDiagnostics />} />
    </Tab>
    <Tab value="settings" label="Settings" icon="settings"><PluginSettings /></Tab>
  </Tabs>
}

function PluginSettings() {
  return <SettingsView form={{
    harness: read(harness), binary: read(binary), setup: read(setupMode),
    planning: read(planBusy), saving: read(saving), plan: read(planReport), saved: read(settingsFeedback),
    onHarness: value => { set(harness, value); set(planReport, null) },
    onBinary: value => { set(binary, value); set(settingsFeedback, null) },
    onSetup: value => { set(setupMode, value === 'off' ? 'off' : 'suggest'); set(settingsFeedback, null) },
    onPlan: planSetup, onSave: saveSettings
  }} />
}

function DoctorDiagnostics() {
  return <Diagnostics button={<DoctorButton />} busy={read(doctorBusy)} report={read(doctorReport)} />
}

function RecoveryDiagnostics() {
  return read(doctorBusy) || read(doctorReport) ? <DoctorDiagnostics /> : null
}

function Offline({ error }: { error: string }) {
  return <Callout tone="warning" title="Dashboard offline">
    <Stack gap="sm">
      <Text>Run skill-issue ui in a terminal, then press Refresh.</Text>
      <Text muted size="sm">{error}</Text>
      <QuickActions primary />
    </Stack>
  </Callout>
}

export default function Panel() {
  const data = read(dashboard)
  const error = read(failure)
  return <Stack gap="md">
    <Header data={data} />
    {error && <Offline error={error} />}
    {data && <DashboardTabs data={data} />}
    {!data && !error && !read(refreshing) && <Text muted>Focus a local worktree.</Text>}
    {!data && <RecoveryDiagnostics />}
  </Stack>
}
