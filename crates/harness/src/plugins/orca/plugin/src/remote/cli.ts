// Remote and WSL CLI execution layer for skill-issue dashboards and actions.
// Executes skill-issue CLI JSON commands over WSL or SSH Exec without remote open ports.
import { execFile } from 'node:child_process'
import type { OrcaWorkerApi } from 'orca/worker'
import { readCliGovernance } from '../governance/request'
import {
  doctorReport, envelope, errorMessage, healthInfo, healthSummary, parseLookup, parseSessions, parseSkills,
  selectedSession, settings, setupGuidance, setupScopeFor, tokenStats, tokenSummary,
  type Control, type Dashboard, type LookupResult, type Session, type Skill, type WorktreeSummary
} from '../protocol'
export { setupGuidance, setupScopeFor } from '../protocol'
import { arrayField, nonempty, record } from '../wire/fields'
import {
  execFirstLine, normalizePosixRoot, parseWslMapping, wslCandidates, wslExec,
  type Exec, type ExecResult
} from '../wsl/bridge'
import type { HostCache } from './cache'
import {
  isNonLocalWorkspace, resolveRemoteFocus, type ListedWorkspace, type ResolvedRemoteFocus
} from './router'
import { parseRemoteHostMapping, remoteCandidates, sshExec } from './ssh'

export type LocalWorktree = { id: string; name: string; path: string; projectId?: string | null }
export type LocalScope = { kind: 'local'; focus: LocalWorktree; worktrees: LocalWorktree[] }
export type FocusScope = { kind: 'none' } | LocalScope | ResolvedRemoteFocus
type ConnectedRemote = Extract<ResolvedRemoteFocus, { kind: 'wsl' | 'ssh' }>

export const defaultExec: Exec = (file, args, { cwd, timeoutMs }) =>
  new Promise((resolve) => {
    execFile(file, args, { cwd, encoding: 'utf8', timeout: timeoutMs, maxBuffer: 4 * 1024 * 1024, windowsHide: true },
      (error, stdout, stderr) => {
        const code = error === null ? 0 : typeof error.code === 'number' ? error.code : null
        resolve({ code, stdout: stdout ?? '', stderr: stderr ?? '', failed: code === null && error !== null ? error.message : null })
      })
  })

export async function resolveWorkspaceFocus(
  orca: OrcaWorkerApi,
  hostCache: HostCache,
  exec: Exec
): Promise<FocusScope> {
  const [context, listed] = await Promise.all([
    orca.host.call('workspace.readContext'),
    orca.host.call('workspace.list')
  ])
  if (!context?.workspaceId) return { kind: 'none' }
  const all: ListedWorkspace[] = listed.workspaces
  const local = all.filter((w) => w.kind === 'worktree' && !isNonLocalWorkspace(w))
  const localFocus = local.find((w) => w.id === context.workspaceId)
  if (localFocus) {
    const siblings = local.filter((w) => w.id !== localFocus.id && localFocus.projectId != null && w.projectId === localFocus.projectId)
    return { kind: 'local', focus: localFocus, worktrees: [localFocus, ...siblings] }
  }
  if (all.some((w) => w.id === context.workspaceId && w.kind !== 'worktree' && !isNonLocalWorkspace(w))) {
    return { kind: 'none' }
  }
  return resolveRemoteFocus(exec, hostCache, all, context, settings(await orca.settings.get()))
}

export async function savePluginSettings(orca: OrcaWorkerApi, hostCache: HostCache, input: unknown) {
  const next = settings(input)
  const wslErr = parseWslMapping(next.wslDistro).error
  if (wslErr !== null) throw new Error(wslErr)
  const remoteErr = parseRemoteHostMapping(next.remoteHosts).error
  if (remoteErr !== null) throw new Error(remoteErr)
  await orca.settings.set('binary', next.binary)
  await orca.settings.set('setup', next.setup)
  await orca.settings.set('wslDistro', next.wslDistro)
  await orca.settings.set('remoteHosts', next.remoteHosts)
  hostCache.clear()
  return next
}

const PROBE_TIMEOUT_MS = 12_000
const COMMAND_TIMEOUT_MS = 20_000

function isSshTransportFailure(result: ExecResult): boolean {
  return result.failed !== null || result.code === 255
}

function transportFailureMessage(target: string, result: ExecResult): string {
  return `cannot reach SSH host ${target}: ${execFirstLine(result)}. Verify non-interactive SSH access or update Remote hosts in Settings.`
}

function trackedSshExec(
  rawBridged: Exec,
  cache: HostCache,
  target: string,
  hostKey: string,
  generation: number
): Exec {
  const limit = cache.limitFor(target)
  return (file, args, options) => limit(async () => {
    const blocked = cache.getUnreachable(hostKey, target)
    if (blocked !== null) return { code: 255, stdout: '', stderr: '', failed: blocked }
    const result = await rawBridged(file, args, options)
    if (isSshTransportFailure(result)) {
      const reason = transportFailureMessage(target, result)
      cache.invalidateHost(hostKey, target, reason, generation)
      return { ...result, failed: reason }
    }
    return result
  })
}

async function probeBinary(
  bridged: Exec,
  candidates: string[],
  stopOnTransportError: boolean
): Promise<{ bin: string } | { lastResult: ExecResult | null }> {
  let lastResult: ExecResult | null = null
  for (const bin of candidates) {
    const probe = await bridged(bin, ['--version'], { cwd: '/', timeoutMs: PROBE_TIMEOUT_MS })
    if (probe.code === 0) return { bin }
    lastResult = probe
    if (stopOnTransportError && isSshTransportFailure(probe)) break
  }
  return { lastResult }
}

async function resolveRemoteClient(
  exec: Exec,
  cache: HostCache,
  scope: ConnectedRemote,
  configuredBinary: string
): Promise<{ run: Exec; bin: string }> {
  const target = scope.kind === 'wsl' ? scope.distro : scope.target
  const blocked = cache.getUnreachable(scope.hostKey, target)
  if (blocked !== null) throw new Error(blocked)

  const generation = cache.generation()
  const rawBridged = scope.kind === 'wsl' ? wslExec(exec, scope.distro) : sshExec(exec, scope.target)
  const run = scope.kind === 'wsl'
    ? rawBridged
    : trackedSshExec(rawBridged, cache, scope.target, scope.hostKey, generation)
  const cachedBin = cache.getBinary(scope.hostKey, target, configuredBinary)
  if (cachedBin !== null) return { run, bin: cachedBin }

  const probeExec: Exec = scope.kind === 'wsl'
    ? rawBridged
    : (file, args, options) => cache.limitFor(scope.target)(() => rawBridged(file, args, options))
  const candidates = scope.kind === 'wsl' ? wslCandidates(configuredBinary) : remoteCandidates(configuredBinary)

  const bin = await cache.dedupeProbe(scope.hostKey, target, configuredBinary, async (probeGen) => {
    const outcome = await probeBinary(probeExec, candidates, scope.kind === 'ssh')
    if ('bin' in outcome) {
      cache.setBinary(scope.hostKey, target, configuredBinary, outcome.bin, probeGen)
      return outcome.bin
    }
    const reason = scope.kind === 'ssh' && outcome.lastResult !== null && isSshTransportFailure(outcome.lastResult)
      ? transportFailureMessage(scope.target, outcome.lastResult)
      : scope.kind === 'wsl'
        ? `cannot run \`skill-issue\` in WSL distribution ${scope.distro}: install skill-issue in WSL or check the WSL distribution setting.`
        : `cannot run \`skill-issue\` on SSH host ${scope.target}: install skill-issue on the remote host or check Remote hosts in Settings.`
    cache.setUnreachable(scope.hostKey, target, reason, probeGen)
    throw new Error(reason)
  })
  return { run, bin }
}

async function runCliJson(
  run: Exec,
  bin: string,
  args: string[],
  cwd: string,
  allowErrorEnvelope = false
): Promise<Record<string, unknown>> {
  const result = await run(bin, args, { cwd, timeoutMs: COMMAND_TIMEOUT_MS })
  if (result.failed !== null) throw new Error(result.failed)
  if (result.code !== 0 && !(allowErrorEnvelope && result.stdout.trim() !== '')) {
    throw new Error(`skill-issue ${args[0]} failed: ${execFirstLine(result)}`)
  }
  return envelope(JSON.parse(result.stdout))
}

function sameWorktree(left: string, right: string): boolean {
  return normalizePosixRoot(left) === normalizePosixRoot(right)
}

export function buildWorktreeLabels<T extends { name: string; path: string }>(
  worktrees: T[],
  sessions: Session[],
  normalize = true
): string[] {
  return worktrees.map((w) => {
    const count = sessions.filter((s) => normalize ? sameWorktree(s.worktree, w.path) : s.worktree === w.path).length
    return `${w.name}: ${count} ${count === 1 ? 'session' : 'sessions'}`
  })
}

export function buildWorktreeSummaries<T extends { id: string; name: string; path: string }>(
  worktrees: T[],
  focus: T,
  sessions: Session[],
  normalize = true
): WorktreeSummary[] {
  return worktrees.map((w) => ({
    id: w.id,
    name: w.name,
    path: w.path,
    sessionCount: sessions.filter((s) => normalize ? sameWorktree(s.worktree, w.path) : s.worktree === w.path).length,
    focused: w.id === focus.id
  }))
}

export function selectWorktree<T extends { id: string }>(worktrees: T[], focus: T, workspaceId?: string): T {
  return workspaceId ? (worktrees.find((w) => w.id === workspaceId) ?? focus) : focus
}

export function requireWorktree<T extends { id: string }>(worktrees: T[], focus: T, workspaceId?: string): T {
  if (workspaceId === undefined) return focus
  const target = worktrees.find((w) => w.id === workspaceId)
  if (!target) throw new Error('The focused worktree has changed.')
  return target
}

function aggregateMetrics(sessions: Session[]): Record<string, unknown> {
  const saved = sessions.filter((s) => s.saved !== null).reduce((sum, s) => sum + (s.saved ?? 0), 0)
  const hasSaved = sessions.some((s) => s.saved !== null)
  const baseline = sessions.filter((s) => s.baseline != null).reduce((sum, s) => sum + (s.baseline ?? 0), 0)
  const hasBaseline = sessions.some((s) => s.baseline != null)
  return {
    net_tokens_saved_est: hasSaved ? saved : null,
    static_baseline_est: hasBaseline ? baseline : null
  }
}

function extractHealthPayload(raw: Record<string, unknown>): Record<string, unknown> {
  if (raw.error === undefined) return raw
  const err = record(raw.error)
  if (err.details !== undefined) {
    const details = record(err.details)
    if (details.report !== undefined) return record(details.report)
  }
  return {}
}

type FeedControls = {
  connect(): void
  disconnect(): void
}

export function createFeedGuard(feed: FeedControls) {
  let focusGen = 0
  let nextSeq = 0
  let appliedSeq = 0
  let appliedKind: 'local' | 'other' | null = null
  return {
    bumpFocus() { focusGen += 1; appliedSeq = ++nextSeq; appliedKind = null },
    begin() { return { focus: focusGen, seq: ++nextSeq } },
    sync(ticket: { focus: number; seq: number }, isLocal: boolean, allowConnect: boolean) {
      if (ticket.focus !== focusGen) return
      if (ticket.seq < appliedSeq) {
        if (isLocal && allowConnect && appliedKind === 'local') feed.connect()
        return
      }
      appliedSeq = ticket.seq
      appliedKind = isLocal ? 'local' : 'other'
      if (isLocal) {
        if (allowConnect) feed.connect()
      } else {
        feed.disconnect()
      }
    }
  }
}

export function remoteDiagnosticDashboard(
  workspaceId: string,
  name: string,
  hostLabel: string,
  reason: string,
  nav?: { focusedWorkspaceId?: string; worktrees?: string[]; worktreeItems?: WorktreeSummary[] }
): Dashboard {
  return {
    workspaceId,
    focusedWorkspaceId: nav?.focusedWorkspaceId ?? workspaceId,
    name,
    sessions: [],
    worktrees: nav?.worktrees ?? [],
    worktreeItems: nav?.worktreeItems ?? [],
    health: reason,
    metrics: '',
    uiUrl: '',
    healthInfo: healthInfo({}),
    tokenStats: tokenStats({}),
    governance: null,
    governanceError: null,
    hostLabel,
    remote: true,
    remoteNotice: reason
  }
}

export async function remoteDashboard(
  exec: Exec,
  cache: HostCache,
  scope: ConnectedRemote,
  configuredBinary: string,
  options: { workspaceId?: string; includeGovernance?: boolean } = {}
): Promise<Dashboard> {
  const target = selectWorktree(scope.worktrees, scope.focus, options.workspaceId)
  try {
    const { run, bin } = await resolveRemoteClient(exec, cache, scope, configuredBinary)
    const [statusDoc, doctorDoc, audit] = await Promise.all([
      runCliJson(run, bin, ['session', 'status', '--json'], target.path),
      runCliJson(run, bin, ['doctor', '--json'], target.path, true).catch(() => ({})),
      options.includeGovernance
        ? readCliGovernance((args) => runCliJson(run, bin, args, target.path), target.path)
        : Promise.resolve(null)
    ])
    const allSessions = parseSessions(statusDoc)
    const worktreeSessions = allSessions.filter((s) => sameWorktree(s.worktree, target.path))
    const health = extractHealthPayload(doctorDoc)
    const metrics = aggregateMetrics(worktreeSessions)
    return {
      workspaceId: target.id,
      focusedWorkspaceId: scope.focus.id,
      name: target.name,
      worktrees: buildWorktreeLabels(scope.worktrees, allSessions),
      worktreeItems: buildWorktreeSummaries(scope.worktrees, scope.focus, allSessions),
      sessions: worktreeSessions,
      health: healthSummary(health),
      metrics: tokenSummary(metrics),
      uiUrl: '',
      healthInfo: healthInfo(health),
      tokenStats: tokenStats(metrics),
      hostLabel: scope.hostLabel,
      remote: true,
      ...audit
    }
  } catch (error) {
    return remoteDiagnosticDashboard(target.id, target.name, scope.hostLabel, errorMessage(error), {
      focusedWorkspaceId: scope.focus.id,
      worktrees: buildWorktreeLabels(scope.worktrees, []),
      worktreeItems: buildWorktreeSummaries(scope.worktrees, scope.focus, [])
    })
  }
}

export async function remoteSessionSkills(
  exec: Exec,
  cache: HostCache,
  scope: ConnectedRemote,
  configuredBinary: string,
  input: { workspaceId: string; key: string }
): Promise<Skill[]> {
  const target = requireWorktree(scope.worktrees, scope.focus, input.workspaceId)
  const { run, bin } = await resolveRemoteClient(exec, cache, scope, configuredBinary)
  const doc = await runCliJson(run, bin, ['session', 'status', '--json'], target.path)
  const sessions = parseSessions(doc).filter((s) => sameWorktree(s.worktree, target.path))
  const session = selectedSession(sessions, input.key)
  if (!session) throw new Error('Select a concrete session in the focused worktree.')
  const rawRow = arrayField(doc, 'sessions').map(record).find((row) => nonempty(row.session_pk) === session.pk)
  if (!rawRow) throw new Error('Selected session was not found in remote status output.')
  return parseSkills(rawRow)
}

export async function remoteLookup(
  exec: Exec,
  cache: HostCache,
  scope: ConnectedRemote,
  configuredBinary: string,
  input: { workspaceId?: string; query: string }
): Promise<LookupResult> {
  const query = input.query.trim()
  if (!query) throw new Error('Enter a prompt to test skill routing.')
  const target = requireWorktree(scope.worktrees, scope.focus, input.workspaceId)
  const { run, bin } = await resolveRemoteClient(exec, cache, scope, configuredBinary)
  const doc = await runCliJson(run, bin, ['skills', 'lookup', '--limit', '8', '--json', '--', query], target.path)
  return parseLookup(doc, query)
}

export async function remoteDoctor(
  exec: Exec,
  cache: HostCache,
  scope: ConnectedRemote,
  configuredBinary: string
): Promise<string> {
  const { run, bin } = await resolveRemoteClient(exec, cache, scope, configuredBinary)
  const doc = await runCliJson(run, bin, ['doctor', '--json', '--probe-scorer'], scope.focus.path, true)
  return doctorReport(doc)
}

export async function remotePlanSetup(
  exec: Exec,
  cache: HostCache,
  scope: ConnectedRemote,
  configuredBinary: string,
  harness: string
): Promise<string> {
  const planScope = setupScopeFor(harness)
  const { run, bin } = await resolveRemoteClient(exec, cache, scope, configuredBinary)
  const result = await run(bin, ['setup', harness, '--scope', planScope, '--plan'], {
    cwd: scope.focus.path,
    timeoutMs: COMMAND_TIMEOUT_MS
  })
  if (result.failed !== null) throw new Error(result.failed)
  if (result.code !== 0) throw new Error(`skill-issue setup failed: ${execFirstLine(result)}`)
  return setupGuidance(harness, planScope, `${scope.focus.name} (${scope.hostLabel})`)
}

export async function remoteControl(
  exec: Exec,
  cache: HostCache,
  scope: ConnectedRemote,
  configuredBinary: string,
  input: Control
): Promise<string> {
  if (input.action !== 'preview') {
    throw new Error('Pin and mute require the local skill-issue UI server and are unavailable on remote worktrees.')
  }
  const target = requireWorktree(scope.worktrees, scope.focus, input.workspaceId)
  const { run, bin } = await resolveRemoteClient(exec, cache, scope, configuredBinary)
  const doc = await runCliJson(run, bin, ['skills', 'load', '--json', '--', input.skill], target.path)
  if (nonempty(doc.scope_root_id) !== input.root || nonempty(doc.skill_id) !== input.skill) {
    throw new Error('The selected skill is shadowed or changed on the remote host. Refresh and try again.')
  }
  if (typeof doc.content !== 'string') {
    throw new Error('Remote skill-issue did not return skill content for preview.')
  }
  return doc.content
}
