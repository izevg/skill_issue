import {
  atom, plugin, read, set, shell, Stack, Tab, Tabs, type Atom, type PanelContext
} from 'orca'
import { clampPastTimestamp } from './metrics/format'
import {
  canonicalJson, controlTarget, dashboardFromWorker, errorMessage, preferredKey, selectedSession,
  type Control, type Dashboard, type LookupResult, type Skill
} from './protocol'
import { parseRemoteHostMapping } from './remote/ssh'
import {
  Diagnostics, EmptyPanelBody, HealthView, LoadedPanelBody, PanelHeader, SessionsView, SettingsView,
  TestView, WorktreesView, type Feedback, type Preview
} from './views'
import { parseWslMapping } from './wsl/bridge'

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
const wslDistro = atom('')
const remoteHosts = atom('')
const wslError = atom<string | null>(null)
const remoteHostsError = atom<string | null>(null)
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
    set(preview, null)
    set(skillFeedback, null)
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
  set(wslError, null)
  set(remoteHostsError, null)
  ctx.subscriptions.push(plugin.on('skill-issue.changed', ({ focusChanged }) => {
    pendingSilentSync = !focusChanged
    return focusChanged ? refresh(true) : silentRefresh()
  }))
  refresh(true)
  plugin.request('skill-issue.settings').then(config => {
    set(binary, config.binary)
    set(setupMode, config.setup)
    set(wslDistro, config.wslDistro ?? '')
    set(remoteHosts, config.remoteHosts ?? '')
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

function validateRemoteSettings(): boolean {
  const wslParsed = parseWslMapping(read(wslDistro))
  const remoteParsed = parseRemoteHostMapping(read(remoteHosts))
  set(wslError, wslParsed.error)
  set(remoteHostsError, remoteParsed.error)
  return wslParsed.error === null && remoteParsed.error === null
}

function saveSettings() {
  if (!validateRemoteSettings()) {
    set(settingsFeedback, null)
    return Promise.resolve()
  }
  return runFeedback(saving, settingsFeedback, async () => {
    const saved = await plugin.request('skill-issue.configure', {
      binary: read(binary), setup: read(setupMode),
      wslDistro: read(wslDistro).trim(), remoteHosts: read(remoteHosts).trim()
    })
    set(binary, saved.binary)
    set(setupMode, saved.setup)
    set(wslDistro, saved.wslDistro ?? '')
    set(remoteHosts, saved.remoteHosts ?? '')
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

function DashboardTabs({ data }: { data: Dashboard }) {
  const probe = {
    query: read(probeQuery), busy: read(probeBusy), error: read(probeError), result: read(probeResult),
    onQuery: (value: string) => set(probeQuery, value), onRun: runProbe
  }
  return (
    <Tabs label="Dashboard views" value={read(tab)} onChange={value => set(tab, value)}>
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
        <HealthView data={data} diagnostics={<Diagnostics busy={read(doctorBusy)} report={read(doctorReport)} />}
          onOpenWebUi={!data.remote && data.uiUrl ? () => openWebUi(data.uiUrl) : undefined} />
      </Tab>
      <Tab value="settings" label="Settings" icon="settings"><PluginSettings /></Tab>
    </Tabs>
  )
}

function PluginSettings() {
  const clearRemote = () => set(settingsFeedback, null)
  return (
    <SettingsView form={{
      harness: read(harness), binary: read(binary), setup: read(setupMode),
      wslDistro: read(wslDistro), remoteHosts: read(remoteHosts),
      wslError: read(wslError), remoteHostsError: read(remoteHostsError),
      planning: read(planBusy), saving: read(saving), plan: read(planReport), saved: read(settingsFeedback),
      onHarness: value => { set(harness, value); set(planReport, null) },
      onBinary: value => { set(binary, value); clearRemote() },
      onSetup: value => { set(setupMode, value === 'off' ? 'off' : 'suggest'); clearRemote() },
      onWslDistro: value => { set(wslDistro, value); set(wslError, null); clearRemote() },
      onRemoteHosts: value => { set(remoteHosts, value); set(remoteHostsError, null); clearRemote() },
      onPlan: planSetup, onSave: saveSettings
    }} />
  )
}

export default function Panel() {
  flushVisibleSync()
  const data = read(dashboard)
  const error = read(failure)
  const showDoctor = read(doctorBusy) || read(doctorReport) !== null
  const diagnostics = showDoctor ? <Diagnostics busy={read(doctorBusy)} report={read(doctorReport)} /> : null
  return (
    <Stack gap="md">
      <PanelHeader props={{
        data, refreshing: read(refreshing), doctorBusy: read(doctorBusy), failure: error,
        refreshedAt: read(refreshedAt), webError: read(webFailure),
        onRefresh: () => refresh(false), onDoctor: runDoctor, onWebUi: openWebUi, onBack: backToFocused
      }} />
      {data
        ? <LoadedPanelBody notice={data.remoteNotice} onOpenSettings={() => set(tab, 'settings')} tabs={<DashboardTabs data={data} />} />
        : <EmptyPanelBody error={error} refreshing={read(refreshing)} diagnostics={diagnostics} />}
    </Stack>
  )
}
