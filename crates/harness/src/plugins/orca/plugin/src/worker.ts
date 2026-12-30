import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { homedir } from 'node:os'
import { isAbsolute, join } from 'node:path'
import type { OrcaWorkerApi } from 'orca/worker'
import { HttpError, readGovernance } from './governance/request'
import {
  consumeEvents, doctorReport, envelope, errorMessage, healthInfo, healthSummary, origin, parseLookup, parseSessions, parseSkills,
  previewPath, record, selectedSession, settings, skillPath, statusBarPayload, tokenStats, tokenSummary,
  type Control, type Dashboard, type LookupResult, type Session, type Skill
} from './protocol'
import { createHostCache, type HostCache } from './remote/cache'
import {
  buildWorktreeLabels, buildWorktreeSummaries, createFeedGuard, defaultExec, remoteControl, remoteDashboard,
  remoteDiagnosticDashboard, remoteDoctor, remoteLookup, remotePlanSetup, remoteSessionSkills, requireWorktree,
  resolveWorkspaceFocus, savePluginSettings, selectWorktree, setupGuidance, setupScopeFor, type LocalScope
} from './remote/cli'
import { isNonLocalWorkspace, type ListedWorkspace } from './remote/router'
import type { Exec } from './wsl/bridge'

type Worktree = { id: string; name: string; path: string; projectId?: string | null }
type Api = (path: string, body?: Record<string, unknown>, timeoutMs?: number, signal?: AbortSignal) =>
  Promise<Record<string, unknown>>
type Launch = { agent: string; workspaceId: string | null; workspaceKind: string | null }

/** Tests replace the remote/WSL process runner without spawning real ssh or wsl.exe. */
export const runner: { exec: Exec } = { exec: defaultExec }

const harnesses = new Set([
  'antigravity', 'claude', 'codex', 'cursor', 'hermes', 'kimi', 'openclaw', 'opencode', 'pi', 'qoder', 'zcode'
])

function invoke(binary: string, args: string[], cwd: string, json = false): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(binary, args, { cwd, encoding: 'utf8', timeout: 15_000, maxBuffer: 1024 * 1024 }, (error, stdout) => {
      if (error?.code === 'ENOENT' && binary === 'skill-issue') {
        resolve(invoke(join(homedir(), '.local', 'bin', binary), args, cwd, json))
        return
      }
      if (error && !(json && stdout)) reject(new Error(`skill-issue ${args[0]} failed (${error.code ?? 'execution error'}).`))
      else resolve(stdout)
    })
  })
}

async function requestApi(url: string, token: string, body?: Record<string, unknown>, timeoutMs = 5000, signal?: AbortSignal) {
  const headers = new Headers({ Authorization: `Bearer ${token}` })
  if (body) {
    headers.set('Idempotency-Key', randomUUID())
    headers.set('Content-Type', 'application/json')
  }
  const timeout = AbortSignal.timeout(timeoutMs)
  const response = await fetch(url, {
    method: body ? 'POST' : 'GET', headers, body: body && JSON.stringify(body),
    redirect: 'error', signal: signal ? AbortSignal.any([signal, timeout]) : timeout
  })
  if (!response.ok) throw new HttpError(response.status)
  return envelope(await response.json())
}

function absoluteEnvironment(name: string): string | undefined {
  const path = process.env[name]
  return path && isAbsolute(path) ? path : undefined
}

function cacheDirectory(): string {
  const override = absoluteEnvironment('SKILL_ISSUE_CACHE_DIR')
  if (override) return override
  if (process.platform === 'win32') {
    return join(absoluteEnvironment('LOCALAPPDATA') ?? join(homedir(), 'AppData', 'Local'), 'skill-issue', 'cache')
  }
  return join(absoluteEnvironment('XDG_CACHE_HOME') ?? join(homedir(), '.cache'), 'skill-issue')
}

async function attachApi(signal?: AbortSignal) {
  const contents = await readFile(join(cacheDirectory(), 'ui-session.json'), { encoding: 'utf8', signal }).catch((error: unknown) => {
    if (record(error).code === 'ENOENT') throw new Error('Start skill-issue ui to connect the dashboard.')
    throw error
  })
  const discovery = record(JSON.parse(contents))
  const address = origin(discovery.url)
  const token = discovery.token
  if (typeof token !== 'string' || !/^[A-Za-z0-9_~+/=-]{32,512}$/.test(token)) {
    throw new Error('Invalid skill-issue UI capability.')
  }
  const api: Api = (path, body, timeoutMs, signal) => requestApi(address + path, token, body, timeoutMs, signal)
  const events = (cursor: string, signal: AbortSignal) => fetch(address + '/api/v1/events/stream', {
    headers: { Authorization: `Bearer ${token}`, Accept: 'text/event-stream', 'Last-Event-ID': cursor },
    redirect: 'error', signal
  })
  return { uiUrl: address, api, events }
}

async function streamCursor(api: Api, signal: AbortSignal): Promise<string> {
  const { snapshot_event_seq: cursor } = await api('/api/v1/sessions', undefined, undefined, signal)
  if (typeof cursor !== 'number' || !Number.isSafeInteger(cursor) || cursor < 0) {
    throw new Error('Invalid skill-issue snapshot cursor.')
  }
  return String(cursor)
}

function followEvents(changed: () => void, log: (message: string) => void) {
  const delays = [2000, 5000, 10_000]
  let controller: AbortController | null = null
  let disposed = false
  let failures = 0
  let cursor: string | undefined
  let needsResync = false
  let connecting = false
  let retry: ReturnType<typeof setTimeout> | undefined
  let debounce: ReturnType<typeof setTimeout> | undefined

  function notify() {
    clearTimeout(debounce)
    debounce = setTimeout(changed, 250).unref()
  }

  function opened(signal: AbortSignal) {
    if (signal.aborted) return
    if (failures > 0 || needsResync) notify()
    failures = 0
    needsResync = false
  }

  async function readFeed(signal: AbortSignal) {
    const { api, events } = await attachApi(signal)
    cursor ??= await streamCursor(api, signal)
    const resync = await consumeEvents(await events(cursor, signal), () => opened(signal), id => {
      if (signal.aborted) return
      cursor = id ?? cursor
      notify()
    })
    if (resync) {
      cursor = undefined
      needsResync = true
    }
    return resync
  }

  async function follow(signal: AbortSignal) {
    const resync = await readFeed(signal).catch(error => {
      if (!signal.aborted && failures === 0) log(`skill-issue events: ${errorMessage(error)}`)
      return false
    })
    if (signal.aborted) return
    connecting = false
    retry = setTimeout(connect, delays[failures]).unref()
    if (!resync) failures = Math.min(failures + 1, delays.length - 1)
  }

  function connect() {
    if (disposed || connecting) return
    clearTimeout(retry)
    connecting = true
    controller = new AbortController()
    follow(controller.signal)
  }

  function disconnect() {
    controller?.abort()
    controller = null
    connecting = false
    clearTimeout(retry)
    clearTimeout(debounce)
  }

  return { connect, disconnect, dispose() { disposed = true; disconnect() } }
}

async function localWorktrees(orca: OrcaWorkerApi, signal?: AbortSignal): Promise<Worktree[]> {
  const { workspaces } = await orca.host.call('workspace.list', undefined, { signal })
  return workspaces.filter((w: ListedWorkspace) => w.kind === 'worktree' && !isNonLocalWorkspace(w))
}

function launchHarness(event: Launch): string | null {
  if (event.workspaceKind !== 'worktree' || event.workspaceId === null) return null
  const harness = event.agent === 'qoder-cn' ? 'qoder' : event.agent
  return harnesses.has(harness) ? harness : null
}

async function launchBudget(run: (signal: AbortSignal) => Promise<void>) {
  const controller = new AbortController()
  let timer: ReturnType<typeof setTimeout> | undefined
  const deadline = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      const error = new Error('Hook setup suggestion timed out.')
      controller.abort(error)
      reject(error)
    }, 1800)
  })
  try {
    await Promise.race([run(controller.signal), deadline])
  } finally {
    clearTimeout(timer)
  }
}

export function launchObserver(orca: OrcaWorkerApi) {
  const suggested = new Set<string>()
  async function suggest(workspaceId: string | null, harness: string, signal: AbortSignal) {
    const config = settings(await orca.settings.get())
    signal.throwIfAborted()
    if (config.setup === 'off') return
    const workspace = (await localWorktrees(orca, signal)).find(w => w.id === workspaceId)
    signal.throwIfAborted()
    if (!workspace) return
    const key = JSON.stringify([workspace.id, harness])
    if (suggested.has(key)) return
    suggested.add(key)
    await orca.host.call('notifications.show', {
      title: 'Review skill-issue hook setup',
      body: `In ${workspace.name}, review skill-issue setup ${harness} --scope ${setupScopeFor(harness)} --plan.`
    }, { signal })
  }
  return async (event: Launch): Promise<void> => {
    const harness = launchHarness(event)
    if (harness === null) return
    await launchBudget(signal => suggest(event.workspaceId, harness, signal))
      .catch(error => orca.log(`agent.launch.before: ${errorMessage(error)}`))
  }
}

async function readLocalDashboard(scope: LocalScope, workspaceId?: string, includeGovernance = false): Promise<Dashboard> {
  const { api, uiUrl } = await attachApi()
  const target = selectWorktree(scope.worktrees, scope.focus, workspaceId)
  const [rows, health, metrics, audit] = await Promise.all([
    api('/api/v1/sessions'), api('/api/v1/health'), api('/api/v1/metrics/summary'),
    includeGovernance ? readGovernance(api, target.path) : null
  ])
  const sessions = parseSessions(rows)
  return {
    workspaceId: target.id, focusedWorkspaceId: scope.focus.id, name: target.name,
    worktrees: buildWorktreeLabels(scope.worktrees, sessions, false),
    worktreeItems: buildWorktreeSummaries(scope.worktrees, scope.focus, sessions, false),
    sessions: sessions.filter(s => s.worktree === target.path),
    health: healthSummary(health), metrics: tokenSummary(metrics),
    uiUrl, healthInfo: healthInfo(health), tokenStats: tokenStats(metrics), ...audit
  }
}

async function localWithSession(scope: LocalScope, input: { workspaceId: string; key: string }) {
  const target = scope.worktrees.find(w => w.id === input.workspaceId)
  if (!target) throw new Error('The focused worktree has changed.')
  const { api } = await attachApi()
  const sessions = parseSessions(await api('/api/v1/sessions'))
  const session = selectedSession(sessions.filter(s => s.worktree === target.path), input.key)
  if (!session) throw new Error('Select a concrete session in the focused worktree.')
  return { session, api }
}

async function localControl(input: Control, { api, session }: { api: Api; session: Session }): Promise<string> {
  if (session.generation !== input.generation) throw new Error('The session changed. Refresh and try again.')
  const skills = parseSkills(await api(`/api/v1/sessions/${session.pk}`))
  const skill = skills.find(row => row.root === input.root && row.id === input.skill)
  if (!skill) throw new Error('This skill is no longer listed for the selected session.')
  if (input.action === 'preview') {
    const preview = await api(previewPath(skill))
    if (preview.read_only !== true || typeof preview.content !== 'string') {
      throw new Error('The server did not return a read-only skill preview.')
    }
    return preview.content
  }
  const fields = { pin: 'pinned', mute: 'muted' }
  if (!Object.hasOwn(fields, input.action) || typeof input.enabled !== 'boolean') throw new Error('Invalid control.')
  await api(`${skillPath(session, skill)}/${input.action}`, {
    [fields[input.action]]: input.enabled, expected_generation: session.generation
  })
  return 'Session skill updated.'
}

async function localWebUrl(): Promise<string> {
  const { api, uiUrl } = await attachApi()
  try {
    const handoff = await api('/api/v1/auth/browser-handoff', {})
    const candidate = handoff.url
    if (typeof candidate === 'string' && candidate.startsWith(`${uiUrl}/#bootstrap=`)) return candidate
  } catch {
    return uiUrl
  }
  return uiUrl
}

function workspaceRoutes(orca: OrcaWorkerApi, hostCache: HostCache, feedGuard: ReturnType<typeof createFeedGuard>) {
  const binary = async () => settings(await orca.settings.get()).binary
  const scope = () => resolveWorkspaceFocus(orca, hostCache, runner.exec)

  async function dashboard(input?: { workspaceId?: string; background?: boolean }, includeGovernance = false): Promise<Dashboard | null> {
    if (!input?.background) hostCache.clearUnreachable()
    const ticket = feedGuard.begin()
    const current = await scope()
    feedGuard.sync(ticket, current.kind === 'local', !input?.background)
    if (current.kind === 'none') return null
    if (current.kind === 'local') return readLocalDashboard(current, input?.workspaceId, includeGovernance)
    if (current.kind === 'diagnostic') {
      return remoteDiagnosticDashboard(current.workspaceId, current.name, current.hostLabel, current.reason)
    }
    return remoteDashboard(runner.exec, hostCache, current, await binary(), { workspaceId: input?.workspaceId, includeGovernance })
  }

  async function sessionSkills(input: { workspaceId: string; key: string }): Promise<Skill[]> {
    const current = await scope()
    if (current.kind === 'local') {
      const { api, session } = await localWithSession(current, input)
      return parseSkills(await api(`/api/v1/sessions/${session.pk}`))
    }
    if (current.kind === 'wsl' || current.kind === 'ssh') {
      return remoteSessionSkills(runner.exec, hostCache, current, await binary(), input)
    }
    throw new Error('The focused worktree has changed.')
  }

  async function runControl(input: Control): Promise<string> {
    const current = await scope()
    if (current.kind === 'local') return localControl(input, await localWithSession(current, input))
    if (current.kind === 'wsl' || current.kind === 'ssh') {
      return remoteControl(runner.exec, hostCache, current, await binary(), input)
    }
    throw new Error('The focused worktree has changed.')
  }

  async function webUrl(): Promise<string> {
    const current = await scope()
    if (current.kind !== 'local' && current.kind !== 'none') throw new Error('Web UI is only available for local worktrees.')
    return localWebUrl()
  }

  async function lookup(input: { workspaceId?: string; query: string }): Promise<LookupResult> {
    const query = input.query.trim()
    if (!query) throw new Error('Enter a prompt to test skill routing.')
    const current = await scope()
    if (current.kind === 'local') {
      const target = requireWorktree(current.worktrees, current.focus, input.workspaceId)
      const { api } = await attachApi()
      return parseLookup(await api('/api/v1/skills/lookup', { query, project_key: target.path, offline: false, limit: 8 }, 15_000), query)
    }
    if (current.kind === 'wsl' || current.kind === 'ssh') return remoteLookup(runner.exec, hostCache, current, await binary(), input)
    throw new Error(current.kind === 'diagnostic' ? current.reason : 'Focus a local worktree to test skill routing.')
  }

  async function doctor(): Promise<string> {
    const current = await scope()
    if (current.kind === 'none') return 'Focus a local worktree to run doctor.'
    if (current.kind === 'diagnostic') return current.reason
    const bin = await binary()
    if (current.kind === 'local') return doctorReport(envelope(JSON.parse(await invoke(bin, ['doctor', '--json', '--probe-scorer'], current.focus.path, true))))
    return remoteDoctor(runner.exec, hostCache, current, bin)
  }

  async function planSetup(harness: unknown): Promise<string> {
    const current = await scope()
    if (current.kind === 'none') return 'Focus a local worktree to review hook setup.'
    if (current.kind === 'diagnostic') return current.reason
    if (typeof harness !== 'string' || !harnesses.has(harness)) return 'Choose a supported harness in the dashboard.'
    const bin = await binary()
    if (current.kind === 'local') {
      const planScope = setupScopeFor(harness)
      await invoke(bin, ['setup', harness, '--scope', planScope, '--plan'], current.focus.path)
      return setupGuidance(harness, planScope)
    }
    return remotePlanSetup(runner.exec, hostCache, current, bin, harness)
  }

  return { dashboard, sessionSkills, runControl, webUrl, lookup, doctor, planSetup }
}

function dashboardStatus(orca: OrcaWorkerApi, dashboard: ReturnType<typeof workspaceRoutes>['dashboard']) {
  let statusRevision = 0
  return async (background = true) => {
    const revision = ++statusRevision
    const data = await dashboard({ background })
    if (revision !== statusRevision) return
    await orca.host.call('statusBar.update', statusBarPayload(data))
  }
}

let activeFeed: ReturnType<typeof followEvents> | undefined

export function deactivate() {
  activeFeed?.dispose()
  activeFeed = undefined
}

export default function activate(orca: OrcaWorkerApi) {
  deactivate()
  const hostCache = createHostCache()
  let workspaceId: string | undefined
  let refreshStatus: (background?: boolean) => Promise<void> = () => Promise.resolve()

  function changed(focusChanged = false) {
    orca.panels.post('skill-issue.changed', { focusChanged })
    return refreshStatus(!focusChanged).catch(error => orca.log(errorMessage(error)))
  }

  const feed = followEvents(changed, message => orca.log(message))
  activeFeed = feed
  const feedGuard = createFeedGuard(feed)
  const routes = workspaceRoutes(orca, hostCache, feedGuard)
  refreshStatus = dashboardStatus(orca, routes.dashboard)

  orca.panels.handle('skill-issue.dashboard', input => routes.dashboard(input, true))
  orca.panels.handle('skill-issue.session', routes.sessionSkills)
  orca.panels.handle('skill-issue.control', routes.runControl)
  orca.panels.handle('skill-issue.web-url', routes.webUrl)
  orca.panels.handle('skill-issue.lookup', routes.lookup)
  orca.panels.handle('skill-issue.doctor', routes.doctor)
  orca.panels.handle('skill-issue.setup', ({ harness }) => routes.planSetup(harness))
  orca.panels.handle('skill-issue.settings', async () => settings(await orca.settings.get()))
  orca.panels.handle('skill-issue.configure', async input => {
    const next = await savePluginSettings(orca, hostCache, input)
    changed(false)
    return next
  })
  orca.commands.register('skill-issue.doctor', routes.doctor)
  orca.commands.register('skill-issue.setup', routes.planSetup)
  orca.commands.register('skill-issue.status', async () => {
    const data = await routes.dashboard()
    return data ? [data.name, ...data.worktrees, data.health, data.metrics].join('\n') : 'No local worktree focused.'
  })
  orca.events.on('workspace.changed', ({ context }) => {
    if (context?.workspaceId === workspaceId) return
    workspaceId = context?.workspaceId
    feedGuard.bumpFocus()
    return changed(true)
  })
  orca.events.on('workspace.created', () => changed())
  orca.events.on('workspace.removed', () => changed())
  const observe = launchObserver(orca)
  orca.hooks.on('agent.launch.before', event => { observe(event) })
  refreshStatus(false).catch(error => orca.log(errorMessage(error)))
}
