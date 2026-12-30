import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { readFile } from 'node:fs/promises'
import { homedir } from 'node:os'
import { isAbsolute, join } from 'node:path'
import type { OrcaWorkerApi } from 'orca/worker'
import { HttpError, readGovernance } from './governance/request'
import {
  consumeEvents, doctorReport, envelope, errorMessage, healthInfo, healthSummary, origin, parseLookup, parseSessions, parseSkills,
  previewPath, record, selectedSession, settings, skillPath, tokenStats, tokenSummary,
  type Control, type Dashboard, type LookupResult, type Session, type WorktreeSummary
} from './protocol'

type Worktree = { id: string; name: string; path: string; projectId?: string | null }
type Api = (path: string, body?: Record<string, unknown>, timeoutMs?: number, signal?: AbortSignal) =>
  Promise<Record<string, unknown>>
type Launch = { agent: string; workspaceId: string | null; workspaceKind: string | null }

const harnesses = new Set([
  'antigravity', 'claude', 'codex', 'cursor', 'hermes', 'kimi', 'openclaw', 'opencode', 'pi', 'qoder', 'zcode'
])

function invoke(binary: string, args: string[], cwd: string, json = false): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(binary, args, { cwd, encoding: 'utf8', timeout: 15_000, maxBuffer: 1024 * 1024 },
      (error, stdout) => {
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
    const local = absoluteEnvironment('LOCALAPPDATA') ?? join(homedir(), 'AppData', 'Local')
    return join(local, 'skill-issue', 'cache')
  }
  return join(absoluteEnvironment('XDG_CACHE_HOME') ?? join(homedir(), '.cache'), 'skill-issue')
}

async function attachApi(signal?: AbortSignal) {
  const location = join(cacheDirectory(), 'ui-session.json')
  const contents = await readFile(location, { encoding: 'utf8', signal }).catch((error: unknown) => {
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
  const controller = new AbortController()
  const { signal } = controller
  const delays = [2000, 5000, 10_000]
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

  function opened() {
    if (signal.aborted) return
    if (failures > 0 || needsResync) notify()
    failures = 0
    needsResync = false
  }

  async function readFeed() {
    const { api, events } = await attachApi(signal)
    cursor ??= await streamCursor(api, signal)
    const response = await events(cursor, signal)
    const resync = await consumeEvents(response, opened, id => {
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

  async function follow() {
    const resync = await readFeed().catch(error => {
      if (!signal.aborted && failures === 0) log(`skill-issue events: ${errorMessage(error)}`)
      return false
    })
    connecting = false
    if (signal.aborted) return
    retry = setTimeout(connect, delays[failures]).unref()
    if (!resync) failures = Math.min(failures + 1, delays.length - 1)
  }

  function connect() {
    if (signal.aborted || connecting) return
    clearTimeout(retry)
    connecting = true
    follow()
  }

  return { connect, dispose() {
    controller.abort()
    clearTimeout(retry)
    clearTimeout(debounce)
  } }
}

async function localWorktrees(orca: OrcaWorkerApi, signal?: AbortSignal): Promise<Worktree[]> {
  const { workspaces } = await orca.host.call('workspace.list', undefined, { signal })
  return workspaces.filter(w => w.kind === 'worktree' && (w.hostId == null || w.hostId === 'local'))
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
      body: `In ${workspace.name}, review skill-issue setup ${harness} --scope project --plan.`
    }, { signal })
  }

  return async (event: Launch): Promise<void> => {
    const harness = launchHarness(event)
    if (harness === null) return
    await launchBudget(signal => suggest(event.workspaceId, harness, signal))
      .catch(error => orca.log(`agent.launch.before: ${errorMessage(error)}`))
  }
}

function worktreeLabels(worktrees: Worktree[], sessions: Session[]): string[] {
  return worktrees.map(w => {
    const count = sessions.filter(s => s.worktree === w.path).length
    return `${w.name}: ${count} ${count === 1 ? 'session' : 'sessions'}`
  })
}

function worktreeSummaries(worktrees: Worktree[], focus: Worktree, sessions: Session[]): WorktreeSummary[] {
  return worktrees.map(w => ({
    id: w.id,
    name: w.name,
    path: w.path,
    sessionCount: sessions.filter(s => s.worktree === w.path).length,
    focused: w.id === focus.id
  }))
}

function resolveWorktree(worktrees: Worktree[], focus: Worktree, workspaceId?: string): Worktree {
  if (!workspaceId) return focus
  return worktrees.find(w => w.id === workspaceId) ?? focus
}

function workspaceRoutes(orca: OrcaWorkerApi) {
  async function focused() {
    const [context, worktrees] = await Promise.all([orca.host.call('workspace.readContext'), localWorktrees(orca)])
    const focus = worktrees.find(w => w.id === context?.workspaceId)
    if (!focus) return null
    const siblings = worktrees.filter(w => w.id !== focus.id && focus.projectId != null && w.projectId === focus.projectId)
    return { focus, worktrees: [focus, ...siblings] }
  }

  async function connected() {
    const scope = await focused()
    if (!scope) return null
    return { ...scope, ...await attachApi() }
  }

  async function dashboard(input?: { workspaceId?: string }, includeGovernance = false): Promise<Dashboard | null> {
    const data = await connected()
    if (!data) return null
    const { focus, api, uiUrl, worktrees } = data
    const target = resolveWorktree(worktrees, focus, input?.workspaceId)
    const [rows, health, metrics, audit] = await Promise.all([
      api('/api/v1/sessions'), api('/api/v1/health'), api('/api/v1/metrics/summary'),
      includeGovernance ? readGovernance(api, target.path) : null
    ])
    const sessions = parseSessions(rows)
    return {
      workspaceId: target.id, focusedWorkspaceId: focus.id, name: target.name,
      worktrees: worktreeLabels(worktrees, sessions),
      worktreeItems: worktreeSummaries(worktrees, focus, sessions),
      sessions: sessions.filter(s => s.worktree === target.path),
      health: healthSummary(health), metrics: tokenSummary(metrics),
      uiUrl, healthInfo: healthInfo(health), tokenStats: tokenStats(metrics), ...audit
    }
  }

  async function withSession(input: { workspaceId: string; key: string }) {
    const data = await connected()
    const target = data?.worktrees.find(w => w.id === input.workspaceId)
    if (!data || !target) throw new Error('The focused worktree has changed.')
    const sessions = parseSessions(await data.api('/api/v1/sessions'))
    const session = selectedSession(sessions.filter(s => s.worktree === target.path), input.key)
    if (!session) throw new Error('Select a concrete session in the focused worktree.')
    return { session, api: data.api }
  }

  async function webUrl(): Promise<string> {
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

  async function lookup(input: { workspaceId?: string; query: string }): Promise<LookupResult> {
    const query = input.query.trim()
    if (!query) throw new Error('Enter a prompt to test skill routing.')
    const data = await connected()
    if (!data) throw new Error('Focus a local worktree to test skill routing.')
    const target = resolveWorktree(data.worktrees, data.focus, input.workspaceId)
    const response = await data.api('/api/v1/skills/lookup', {
      query, project_key: target.path, offline: false, limit: 8
    }, 15_000)
    return parseLookup(response, query)
  }

  async function doctor(): Promise<string> {
    const scope = await focused()
    if (!scope) return 'Focus a local worktree to run doctor.'
    const { binary } = settings(await orca.settings.get())
    const output = await invoke(binary, ['doctor', '--json', '--probe-scorer'], scope.focus.path, true)
    return doctorReport(envelope(JSON.parse(output)))
  }

  async function planSetup(harness: unknown): Promise<string> {
    const scope = await focused()
    if (!scope) return 'Focus a local worktree to review hook setup.'
    if (typeof harness !== 'string' || !harnesses.has(harness)) return 'Choose a supported harness in the dashboard.'
    const { binary } = settings(await orca.settings.get())
    await invoke(binary, ['setup', harness, '--scope', 'project', '--plan'], scope.focus.path)
    return `Review the plan in the worktree with skill-issue setup ${harness} --scope project --plan.`
  }

  return { dashboard, withSession, webUrl, lookup, doctor, planSetup }
}

async function control(input: Control, { api, session }: { api: Api; session: Session }): Promise<string> {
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

function dashboardStatus(orca: OrcaWorkerApi, dashboard: ReturnType<typeof workspaceRoutes>['dashboard']) {
  let statusRevision = 0
  return async () => {
    const revision = ++statusRevision
    const data = await dashboard()
    if (revision !== statusRevision) return
    await orca.host.call('statusBar.update', {
      id: 'status', text: data ? `skill-issue · ${data.sessions.length} sessions` : 'skill-issue',
      tooltip: data ? [...data.worktrees.slice(0, 12), data.health, data.metrics].join('\n').slice(0, 256) : 'No local worktree focused.'
    })
  }
}

let activeFeed: ReturnType<typeof followEvents> | undefined

export function deactivate() {
  activeFeed?.dispose()
  activeFeed = undefined
}

export default function activate(orca: OrcaWorkerApi) {
  deactivate()
  const { dashboard, withSession, webUrl, lookup, doctor, planSetup } = workspaceRoutes(orca)
  let workspaceId: string | undefined
  const refreshStatus = dashboardStatus(orca, dashboard)

  function changed(focusChanged = false) {
    orca.panels.post('skill-issue.changed', { focusChanged })
    return refreshStatus().catch(error => orca.log(errorMessage(error)))
  }

  const feed = followEvents(changed, message => orca.log(message))
  activeFeed = feed
  orca.panels.handle('skill-issue.dashboard', async input => {
    const data = await dashboard(input, true)
    if (data && !input?.background) feed.connect()
    return data
  })
  orca.panels.handle('skill-issue.session', async input => {
    const { api, session } = await withSession(input)
    return parseSkills(await api(`/api/v1/sessions/${session.pk}`))
  })
  orca.panels.handle('skill-issue.control', async input => control(input, await withSession(input)))
  orca.panels.handle('skill-issue.web-url', webUrl)
  orca.panels.handle('skill-issue.lookup', lookup)
  orca.panels.handle('skill-issue.doctor', doctor)
  orca.panels.handle('skill-issue.setup', ({ harness }) => planSetup(harness))
  orca.panels.handle('skill-issue.settings', async () => settings(await orca.settings.get()))
  orca.panels.handle('skill-issue.configure', async input => {
    const next = settings(input)
    await orca.settings.set('binary', next.binary)
    await orca.settings.set('setup', next.setup)
    return next
  })
  orca.commands.register('skill-issue.doctor', doctor)
  orca.commands.register('skill-issue.setup', planSetup)
  orca.commands.register('skill-issue.status', async () => {
    const data = await dashboard()
    return data ? [data.name, ...data.worktrees, data.health, data.metrics].join('\n') : 'No local worktree focused.'
  })
  orca.events.on('workspace.changed', ({ context }) => {
    if (context?.workspaceId === workspaceId) return
    workspaceId = context?.workspaceId
    feed.connect()
    return changed(true)
  })
  orca.events.on('workspace.created', () => changed())
  orca.events.on('workspace.removed', () => changed())
  const observe = launchObserver(orca)
  orca.hooks.on('agent.launch.before', event => { observe(event) })
  refreshStatus().catch(error => orca.log(errorMessage(error)))
  feed.connect()
}
