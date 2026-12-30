import {
  atom, Badge, Button, Callout, Heading, plugin, read, RelativeTime, Row, set, shell, Spinner, Stack,
  Tab, Tabs, Text, Toolbar, type Atom, type PanelContext
} from 'orca'
import { clampPastTimestamp } from './metrics/format'
import {
  canonicalJson, controlTarget, dashboardFromWorker, errorMessage, preferredKey, selectedSession,
  type Control, type Dashboard, type LookupResult, type Skill
} from './protocol'
import {
  Diagnostics, HealthView, ScorerBadge, SessionsView, SettingsView, TestView, WorktreesView,
  type Feedback, type Preview
} from './views'

const dashboard = atom<Dashboard | null>(null)
const inspectedWorkspace = atom<string | null>(null)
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
const probeQuery = atom('')
const probeBusy = atom(false)
const probeError = atom('')
const probeResult = atom<LookupResult | null>(null)
const saving = atom(false)
const settingsFeedback = atom<Feedback | null>(null)
const binary = atom('skill-issue')
const setupMode = atom<'suggest' | 'off'>('suggest')
const harness = atom('codex')
const tab = atom('sessions')
const webFailure = atom('')
const defaultVisibility = atom(true)
let revision = 0
let focusRevision = 0
let visibility: PanelContext['visible'] = defaultVisibility
let pendingSilentSync = false
let silentSyncRunning = false

function setIfChanged<T>(cell: Atom<T>, value: T): boolean {
  if (canonicalJson(read(cell)) === canonicalJson(value)) return false
  set(cell, value)
  return true
}

function clearSelection() {
  set(selection, '')
  setIfChanged(skills, [])
  clearSkillFeedback()
}

function clearSkillFeedback() {
  set(preview, null)
  set(skillFeedback, null)
}

function resetFocus() {
  focusRevision += 1
  set(dashboard, null)
  set(inspectedWorkspace, null)
  set(refreshedAt, null)
  set(failure, '')
  set(webFailure, '')
  set(planReport, null)
  set(doctorReport, null)
  set(probeError, '')
  set(probeResult, null)
  set(tab, 'sessions')
  clearSelection()
}

function requestSession(data: Dashboard, key: string, background = false) {
  return plugin.request('skill-issue.session', { workspaceId: data.workspaceId, key }).then(rows => ({ rows }), error => {
    if (background) throw error
    return { error: errorMessage(error) }
  })
}

function applySession(result: Awaited<ReturnType<typeof requestSession>>): boolean {
  if ('error' in result) {
    setIfChanged(skillFeedback, { text: result.error, error: true })
    return false
  }
  if (read(skillFeedback)?.error) set(skillFeedback, null)
  return setIfChanged(skills, result.rows)
}

async function requestDashboard(background: boolean) {
  const target = read(inspectedWorkspace)
  const raw = target || background
    ? await plugin.request('skill-issue.dashboard', { ...(target && { workspaceId: target }), background })
    : await plugin.request('skill-issue.dashboard')
  return dashboardFromWorker(raw, read(dashboard))
}

function applyDashboard(data: Dashboard | null, next: string, detail: Awaited<ReturnType<typeof requestSession>> | null) {
  if (next !== read(selection) || data?.workspaceId !== read(dashboard)?.workspaceId) {
    set(selection, next)
    clearSkillFeedback()
    if (!detail || 'error' in detail) setIfChanged(skills, [])
  }
  const dashboardChanged = setIfChanged(dashboard, data)
  if (read(failure)) set(failure, '')
  const skillsChanged = detail ? applySession(detail) : false
  return dashboardChanged || skillsChanged
}

function selectionFor(data: Dashboard | null): string {
  if (!data) return ''
  const remembered = data.workspaceId === read(dashboard)?.workspaceId ? read(selection) : ''
  return preferredKey(data.sessions, remembered)
}

async function loadDashboard(request: number, silent: boolean) {
  const data = await requestDashboard(silent)
  if (request !== revision) return
  const next = selectionFor(data)
  const detail = data && next ? await requestSession(data, next, silent) : null
  if (request !== revision) return
  const changed = applyDashboard(data, next, detail)
  if (!data || !silent || changed) setIfChanged(refreshedAt, data ? clampPastTimestamp(Date.now()) : null)
}

async function refresh(focusChanged = false) {
  const request = ++revision
  if (focusChanged) resetFocus()
  set(refreshing, true)
  set(sessionLoading, false)
  set(webFailure, '')
  try {
    await loadDashboard(request, false)
  } catch (error) {
    if (request !== revision) return
    clearSelection()
    set(dashboard, null)
    set(failure, errorMessage(error))
    set(refreshedAt, null)
  } finally {
    if (request === revision) {
      set(refreshing, false)
      silentRefresh()
    }
  }
}

function flushVisibleSync() {
  if (!read(visibility) || !pendingSilentSync) return
  pendingSilentSync = false
  const focus = focusRevision
  queueMicrotask(() => {
    if (focus === focusRevision) silentRefresh(true)
  })
}

async function silentRefresh(resume = false): Promise<void> {
  pendingSilentSync ||= resume
  if (!pendingSilentSync || silentSyncRunning || read(refreshing) || read(sessionLoading) || !read(visibility)) return
  pendingSilentSync = false
  const request = revision
  silentSyncRunning = true
  try {
    await loadDashboard(request, true)
  } catch (error) {
    if (request === revision) setIfChanged(failure, errorMessage(error))
  } finally {
    silentSyncRunning = false
    await silentRefresh()
  }
}

async function pick(key: string) {
  const data = read(dashboard)
  if (!data || read(refreshing)) return
  const request = ++revision
  if (silentSyncRunning) pendingSilentSync = true
  clearSelection()
  set(selection, key)
  set(sessionLoading, Boolean(key))
  try {
    const result = key ? await requestSession(data, key) : null
    if (result && request === revision) applySession(result)
  } finally {
    if (request === revision) {
      set(sessionLoading, false)
      silentRefresh()
    }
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
  visibility = ctx.visible ?? defaultVisibility
  pendingSilentSync = false
  ctx.subscriptions.push(plugin.on('skill-issue.changed', ({ focusChanged }) => {
    pendingSilentSync = !focusChanged
    return focusChanged ? refresh(true) : silentRefresh()
  }))
  refresh(true)
  plugin.request('skill-issue.settings').then(config => {
    set(binary, config.binary)
    set(setupMode, config.setup)
  }).catch(error => set(settingsFeedback, { text: errorMessage(error), error: true }))
  return () => {
    visibility = defaultVisibility
    pendingSilentSync = false
    revision += 1
    focusRevision += 1
  }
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

async function inspectWorktree(workspaceId: string) {
  const focusedId = read(dashboard)?.focusedWorkspaceId
  set(inspectedWorkspace, workspaceId === focusedId ? null : workspaceId)
  set(tab, 'sessions')
  await refresh(false)
}

async function backToFocused() {
  set(inspectedWorkspace, null)
  await refresh(false)
}

async function runProbe() {
  const query = read(probeQuery).trim()
  if (!query || read(probeBusy)) return
  const focus = focusRevision
  set(probeBusy, true)
  set(probeError, '')
  try {
    const result = await plugin.request('skill-issue.lookup', {
      workspaceId: read(dashboard)?.workspaceId, query
    })
    if (focus === focusRevision) set(probeResult, result)
  } catch (error) {
    if (focus === focusRevision) set(probeError, errorMessage(error))
  } finally {
    if (focus === focusRevision) set(probeBusy, false)
  }
}

async function openWebUi(fallbackUrl: string) {
  set(webFailure, '')
  let url = fallbackUrl
  try {
    const handoff = await plugin.request('skill-issue.web-url')
    if (typeof handoff === 'string' && handoff.length > 0) url = handoff
  } catch {
    url = fallbackUrl
  }
  try {
    const result = await shell.openExternal(url)
    if (!result.opened && result.reason !== 'cancelled') set(webFailure, `Open ${url} in your browser.`)
  } catch (error) {
    set(webFailure, `Open ${url} in your browser. ${errorMessage(error)}`)
  }
}

function HeaderActions({ url, sibling }: { url: string | undefined; sibling: boolean }) {
  const tip = url ? 'Open the auto-authenticated Web UI in your browser' : 'Connect the dashboard to open the Web UI'
  return <Toolbar label="Panel actions" gap="xs">
    <Button icon="refresh" size="sm" variant="outline" disabled={read(refreshing)} tooltip={read(failure) || undefined}
      onPress={() => refresh(false)}>Refresh</Button>
    <Button icon="activity" size="sm" variant="outline" disabled={read(doctorBusy)} onPress={runDoctor}>Run doctor</Button>
    <Button icon="open-external" size="sm" variant="outline" disabled={!url} tooltip={tip}
      onPress={url ? () => openWebUi(url) : undefined}>Web UI</Button>
    {sibling && <Button icon="branch" size="sm" variant="outline" disabled={read(refreshing)}
      onPress={backToFocused}>Back to focused</Button>}
  </Toolbar>
}

function Header({ data }: { data: Dashboard | null }) {
  const webError = read(webFailure)
  const sibling = Boolean(data?.focusedWorkspaceId && data.workspaceId !== data.focusedWorkspaceId)
  return <Stack gap="sm">
    <Row justify="between" align="center" gap="xs" wrap>
      <Row align="center" gap="xs" wrap>
        <Heading level={2}>{data?.name ?? 'skill-issue'}</Heading>
        {sibling && <Badge tone="accent">Sibling</Badge>}
      </Row>
      {data && <ScorerBadge circuit={data.healthInfo.circuitBreaker} />}
    </Row>
    <HeaderActions url={data?.uiUrl} sibling={sibling} />
    <RefreshStatus at={read(refreshedAt)} />
    {webError ? <Callout title="Web UI could not open" tone="warning"><Text>{webError}</Text></Callout> : null}
  </Stack>
}

function RefreshStatus({ at }: { at: number | null }) {
  if (read(refreshing)) return <Spinner label="Refreshing status…" />
  if (at !== null) return <Text size="sm" muted>Updated <RelativeTime at={clampPastTimestamp(at)} format="short" muted /></Text>
  return null
}

function DashboardTabs({ data }: { data: Dashboard }) {
  const probe = {
    query: read(probeQuery), busy: read(probeBusy), error: read(probeError), result: read(probeResult),
    onQuery: (value: string) => set(probeQuery, value), onRun: runProbe
  }
  return <Tabs label="Dashboard views" value={read(tab)} onChange={value => set(tab, value)}>
    <Tab value="sessions" label="Sessions" icon="layers">
      <Stack gap="md">
        <SessionsView view={{
          data, selected: selectedSession(data.sessions, read(selection)), skills: read(skills), loading: read(sessionLoading),
          refreshing: read(refreshing), busy: read(skillBusy), preview: read(preview), feedback: read(skillFeedback),
          onPick: pick, onAction: control, onClose: () => set(preview, null)
        }} />
        <TestView probe={probe} />
      </Stack>
    </Tab>
    <Tab value="worktrees" label="Worktrees" icon="branch">
      <WorktreesView data={data} onSelect={inspectWorktree} />
    </Tab>
    <Tab value="health" label="Health" icon="gauge">
      <HealthView data={data} diagnostics={<DoctorDiagnostics />}
        onOpenWebUi={data.uiUrl ? () => openWebUi(data.uiUrl) : undefined} />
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
  return <Diagnostics busy={read(doctorBusy)} report={read(doctorReport)} />
}

function Offline({ error }: { error: string }) {
  return <Callout tone="warning" title="Dashboard offline">
    <Stack gap="sm">
      <Text>Run skill-issue ui in a terminal, then press Refresh.</Text>
      <Text muted size="sm">{error}</Text>
    </Stack>
  </Callout>
}

export default function Panel() {
  flushVisibleSync()
  const data = read(dashboard)
  const error = read(failure)
  return <Stack gap="md">
    <Header data={data} />
    {!data && error ? <Offline error={error} /> : null}
    {data && <DashboardTabs data={data} />}
    {!data && !error && !read(refreshing) && <Text muted>Focus a local worktree.</Text>}
    {!data && (read(doctorBusy) || read(doctorReport)) && <DoctorDiagnostics />}
  </Stack>
}
