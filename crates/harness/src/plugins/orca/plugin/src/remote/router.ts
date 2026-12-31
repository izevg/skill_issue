// Host-aware remote SSH, paired-environment, and WSL focus resolution for Orca workspaces.
import { errorMessage, type Settings } from '../protocol'
import {
  execFirstLine,
  isRecord,
  listWslWorktrees,
  matchWslWorktree,
  nonEmptyString,
  parseServerWorktrees,
  parseWslMapping,
  pickWslDistro,
  type Exec,
  type ServerWorktree
} from '../wsl/bridge'
import { HOST_LIST_TTL_MS, UNREACHABLE_TTL_MS, type HostCache, type HostDiscovery, type OrcaHost } from './cache'
import { isValidSshTarget, lookupRemoteHost, parseRemoteHostMapping, type RemoteHostMapping } from './ssh'

export type ListedWorkspace = {
  id: string
  kind: string
  name: string
  path: string
  projectId?: string | null
  hostId?: string | null
  isRemote?: boolean
  remote?: boolean
}

export type RemoteWorktree = {
  id: string
  name: string
  path: string
  projectId: string | null
  hostId: string | null
}

export type RemoteHostResolution =
  | { kind: 'ssh'; target: string; hostKey: string; hostLabel: string }
  | { kind: 'environment'; env: OrcaHost; target: string; hostKey: string; hostLabel: string }
  | { kind: 'disconnected'; reason: string }
  | { kind: 'error'; reason: string }
  | { kind: 'unmatched' }

export type RemoteWorktreeMatch = {
  target: string
  hostKey: string
  hostLabel: string
  focus: ServerWorktree
  siblings: ServerWorktree[]
}

export type RemoteFocusOutcome =
  | { kind: 'resolved'; match: RemoteWorktreeMatch }
  | { kind: 'diagnostic'; reason: string }
  | { kind: 'discovery_error'; reason: string }
  | { kind: 'unmatched' }

export type ResolvedRemoteFocus =
  | { kind: 'wsl'; distro: string; hostKey: string; hostLabel: string; focus: RemoteWorktree; worktrees: RemoteWorktree[] }
  | { kind: 'ssh'; target: string; hostKey: string; hostLabel: string; focus: RemoteWorktree; worktrees: RemoteWorktree[] }
  | { kind: 'diagnostic'; workspaceId: string; name: string; hostLabel: string; reason: string }

type FocusContext = { workspaceId: string; displayName?: string | null }

const HOST_LIST_TIMEOUT_MS = 8_000
const ENV_LIST_TIMEOUT_MS = 10_000
const UNBRIDGED_REASON =
  'This workspace is on a paired or remote Orca Server. Configure WSL distribution or Remote hosts (SSH mapping) in Settings.'

export function isNonLocalWorkspace(w: Pick<ListedWorkspace, 'hostId' | 'isRemote' | 'remote'>): boolean {
  return (w.hostId != null && w.hostId !== 'local') || w.isRemote === true || w.remote === true
}

function toOrcaHost(raw: unknown): OrcaHost | null {
  if (!isRecord(raw)) return null
  const kind = nonEmptyString(raw.kind)
  const id = nonEmptyString(raw.id)
  const name = nonEmptyString(raw.name) ?? id
  if (kind === null || id === null || name === null) return null
  return {
    kind,
    id,
    name,
    selector: nonEmptyString(raw.selector),
    connected: typeof raw.connected === 'boolean' ? raw.connected : null,
    connectionStatus: nonEmptyString(raw.connectionStatus),
    platform: nonEmptyString(raw.platform)
  }
}

/** Parses `orca host list --json` output into normalized host records. */
export function parseOrcaHosts(stdout: string): OrcaHost[] {
  const doc: unknown = JSON.parse(stdout)
  if (!isRecord(doc)) throw new Error('unexpected `orca host list` output')
  if (doc.ok === false) throw new Error(nonEmptyString(doc.error) ?? 'orca host list failed')
  const rows = Array.isArray(doc.hosts)
    ? doc.hosts
    : isRecord(doc.result) && Array.isArray(doc.result.hosts)
      ? doc.result.hosts
      : null
  if (rows === null) throw new Error('unexpected `orca host list` output')
  return rows.map(toOrcaHost).filter((host): host is OrcaHost => host !== null)
}

/** Returns true when Orca reports the host as disconnected. */
export function isHostDisconnected(host: OrcaHost): boolean {
  return host.connected === false || host.connectionStatus === 'disconnected'
}

/** Extracts the safe `--environment` value from an Orca environment host entry. */
export function environmentSelector(host: OrcaHost): string {
  const fromSelector = host.selector?.startsWith('--environment ')
    ? host.selector.slice('--environment '.length).trim()
    : null
  const candidate = fromSelector || host.name || host.id
  return !candidate.startsWith('-') && !/\s/.test(candidate) ? candidate : host.id
}

/** Queries `orca host list --json` with bounded caching and propagates discovery errors. */
export async function listOrcaHosts(exec: Exec, cache: HostCache): Promise<HostDiscovery> {
  const cached = cache.getHosts()
  if (cached !== undefined) return cached
  return cache.dedupeHosts(async (generation) => {
    const result = await exec('orca', ['host', 'list', '--json'], { cwd: '.', timeoutMs: HOST_LIST_TIMEOUT_MS })
    if (result.code !== 0) {
      const discovery: HostDiscovery = { ok: false, error: `Could not query Orca hosts: ${execFirstLine(result)}` }
      cache.setHosts(discovery, generation, UNREACHABLE_TTL_MS)
      return discovery
    }
    try {
      const discovery: HostDiscovery = { ok: true, hosts: parseOrcaHosts(result.stdout) }
      cache.setHosts(discovery, generation, HOST_LIST_TTL_MS)
      return discovery
    } catch (e) {
      const discovery: HostDiscovery = { ok: false, error: `Could not query Orca hosts: ${errorMessage(e)}` }
      cache.setHosts(discovery, generation, UNREACHABLE_TTL_MS)
      return discovery
    }
  })
}

/** Lists local-to-server worktrees hosted on one paired Orca environment. */
export async function listEnvironmentWorktrees(exec: Exec, selector: string): Promise<ServerWorktree[]> {
  if (selector === '' || selector.startsWith('-') || /\s/.test(selector)) {
    throw new Error(`Invalid Orca environment selector: ${selector}`)
  }
  const result = await exec(
    'orca',
    ['worktree', 'list', '--environment', selector, '--json'],
    { cwd: '.', timeoutMs: ENV_LIST_TIMEOUT_MS }
  )
  if (result.code !== 0) throw new Error(execFirstLine(result))
  return parseServerWorktrees(result.stdout)
}

function matchesSshHost(host: OrcaHost, hostId: string): boolean {
  if (host.kind !== 'ssh') return false
  const bare = hostId.startsWith('ssh:') ? hostId.slice(4) : hostId
  return host.id === bare || host.name === bare || `ssh:${host.id}` === hostId || `ssh:${host.name}` === hostId
}

function matchesEnvironmentHost(host: OrcaHost, hostId: string): boolean {
  if (host.kind !== 'environment') return false
  const bare = hostId.replace(/^(?:environment|env|runtime):/, '')
  return host.id === hostId || host.name === hostId || host.id === bare || host.name === bare
}

function resolveEnvironmentSsh(
  env: OrcaHost,
  hosts: OrcaHost[],
  mapping: RemoteHostMapping,
  hostId: string | null
): RemoteHostResolution {
  const sshHost = hosts.find((h) => h.kind === 'ssh' && (h.name === env.name || h.id === env.id))
  if (sshHost !== undefined && isHostDisconnected(sshHost)) {
    return { kind: 'disconnected', reason: `Remote host ${sshHost.name} is disconnected. Reconnect it in Orca.` }
  }
  const explicit = lookupRemoteHost(mapping, [
    hostId, env.id, env.name, `environment:${env.id}`, `runtime:${env.id}`, `runtime:${env.name}`
  ])
  if (explicit !== null) {
    return { kind: 'environment', env, target: explicit, hostKey: `env:${env.id}`, hostLabel: `Remote: ${env.name}` }
  }
  if (sshHost === undefined) {
    return {
      kind: 'disconnected',
      reason: `Remote environment ${env.name} has no matching SSH host. Map ${env.name}=user@host in Remote hosts settings.`
    }
  }
  if (!isValidSshTarget(sshHost.name)) {
    return {
      kind: 'disconnected',
      reason: `SSH host name "${sshHost.name}" is not a valid SSH target. Map ${env.name}=user@host in Remote hosts settings.`
    }
  }
  return { kind: 'environment', env, target: sshHost.name, hostKey: `env:${env.id}`, hostLabel: `Remote: ${env.name}` }
}

function resolveSshEntry(sshHost: OrcaHost, mapping: RemoteHostMapping, hostId: string): RemoteHostResolution {
  if (isHostDisconnected(sshHost)) {
    return { kind: 'disconnected', reason: `SSH host ${sshHost.name} is disconnected. Reconnect it in Orca.` }
  }
  const override = lookupRemoteHost(mapping, [hostId, `ssh:${sshHost.id}`, sshHost.id, `ssh:${sshHost.name}`, sshHost.name])
  if (override !== null) {
    return { kind: 'ssh', target: override, hostKey: hostId, hostLabel: `SSH: ${override}` }
  }
  if (!isValidSshTarget(sshHost.name)) {
    return {
      kind: 'disconnected',
      reason: `SSH host name "${sshHost.name}" is not a valid SSH target. Map ${hostId}=user@host in Remote hosts settings.`
    }
  }
  return { kind: 'ssh', target: sshHost.name, hostKey: hostId, hostLabel: `SSH: ${sshHost.name}` }
}

/** Resolves an SSH or paired environment host for `hostId`, checking known disconnected state first. */
export async function resolveRemoteHost(
  exec: Exec,
  cache: HostCache,
  mapping: RemoteHostMapping,
  hostId: string | null
): Promise<RemoteHostResolution> {
  if (hostId === null) return { kind: 'unmatched' }
  const discovery = await listOrcaHosts(exec, cache)
  const explicit = lookupRemoteHost(mapping, [hostId])
  if (!discovery.ok) {
    return explicit !== null
      ? { kind: 'ssh', target: explicit, hostKey: hostId, hostLabel: `SSH: ${explicit}` }
      : { kind: 'error', reason: discovery.error }
  }
  const sshHost = discovery.hosts.find((host) => matchesSshHost(host, hostId))
  if (sshHost !== undefined) return resolveSshEntry(sshHost, mapping, hostId)
  const env = discovery.hosts.find((host) => matchesEnvironmentHost(host, hostId))
  if (env !== undefined) return resolveEnvironmentSsh(env, discovery.hosts, mapping, hostId)
  if (explicit !== null) {
    return { kind: 'ssh', target: explicit, hostKey: hostId, hostLabel: `SSH: ${explicit}` }
  }
  return { kind: 'unmatched' }
}

type PairedQuery = {
  hosts: OrcaHost[]
  mapping: RemoteHostMapping
  workspaceId: string
  hostId: string | null
  generation: number
}

async function tryEnvironmentFocus(
  exec: Exec,
  env: OrcaHost,
  selector: string,
  query: PairedQuery
): Promise<RemoteFocusOutcome> {
  const entries = await listEnvironmentWorktrees(exec, selector)
  const matched = matchWslWorktree(entries, query.workspaceId)
  if (matched === null) return { kind: 'unmatched' }
  const transport = resolveEnvironmentSsh(env, query.hosts, query.mapping, query.hostId)
  if (transport.kind === 'disconnected' || transport.kind === 'error') {
    return { kind: 'diagnostic', reason: transport.reason }
  }
  if (transport.kind === 'unmatched') return { kind: 'unmatched' }
  return {
    kind: 'resolved',
    match: { target: transport.target, hostKey: transport.hostKey, hostLabel: transport.hostLabel, ...matched }
  }
}

async function queryEnvironmentCandidate(
  exec: Exec,
  cache: HostCache,
  env: OrcaHost,
  query: PairedQuery
): Promise<RemoteFocusOutcome> {
  const selector = environmentSelector(env)
  const cachedError = cache.getEnvironmentError(selector)
  if (cachedError !== null) return { kind: 'discovery_error', reason: cachedError }
  try {
    return await tryEnvironmentFocus(exec, env, selector, query)
  } catch (e) {
    const reason = `Could not query remote environment ${env.name}: ${errorMessage(e)}`
    cache.setEnvironmentError(selector, reason, query.generation)
    return { kind: 'discovery_error', reason }
  }
}

/** Resolves a focused workspace absent from local `workspace.list` across paired Orca environments. */
export async function resolvePairedEnvironmentFocus(
  exec: Exec,
  cache: HostCache,
  mapping: RemoteHostMapping,
  workspaceId: string,
  hostId: string | null
): Promise<RemoteFocusOutcome> {
  const discovery = await listOrcaHosts(exec, cache)
  if (!discovery.ok) return { kind: 'discovery_error', reason: discovery.error }
  const environments = discovery.hosts.filter((host) => host.kind === 'environment')
  const candidates = hostId !== null
    ? environments.filter((env) => matchesEnvironmentHost(env, hostId))
    : environments
  if (candidates.length === 0) return { kind: 'unmatched' }
  const query: PairedQuery = {
    hosts: discovery.hosts, mapping, workspaceId, hostId, generation: cache.generation()
  }
  let lastError: string | null = null
  for (const env of candidates) {
    const outcome = await queryEnvironmentCandidate(exec, cache, env, query)
    if (outcome.kind === 'discovery_error') {
      lastError = outcome.reason
      continue
    }
    if (outcome.kind !== 'unmatched') return outcome
  }
  return lastError !== null ? { kind: 'discovery_error', reason: lastError } : { kind: 'unmatched' }
}

function toRemoteWorktree(entry: ServerWorktree, hostId: string | null): RemoteWorktree {
  return { id: entry.id, name: entry.name, path: entry.path, projectId: entry.repoId ?? entry.projectId, hostId }
}

function listedToRemote(w: ListedWorkspace): RemoteWorktree {
  return { id: w.id, name: w.name, path: w.path, projectId: w.projectId ?? null, hostId: w.hostId ?? null }
}

function findById(list: ListedWorkspace[], workspaceId: string): ListedWorkspace | null {
  return list.find((w) => w.id === workspaceId)
    ?? list.find((w) => w.projectId != null && `${w.projectId}::${w.path}` === workspaceId)
    ?? null
}

function siblingsOf(list: RemoteWorktree[], focus: RemoteWorktree): RemoteWorktree[] {
  return focus.projectId === null ? [focus] : [focus, ...list.filter((w) => w.id !== focus.id && w.projectId === focus.projectId)]
}

type WslAttempt =
  | { kind: 'done'; focus: ResolvedRemoteFocus }
  | { kind: 'fallback'; reason: string | null }

async function attemptWslFocus(
  exec: Exec,
  wsl: { distro: string; explicit: boolean } | null,
  target: { workspaceId: string; name: string; hostId: string | null },
  hasExplicitRemote: boolean
): Promise<WslAttempt> {
  if (wsl === null || (!wsl.explicit && hasExplicitRemote)) return { kind: 'fallback', reason: null }
  const hostLabel = `WSL: ${wsl.distro}`
  try {
    const matched = matchWslWorktree(await listWslWorktrees(exec, wsl.distro), target.workspaceId)
    if (matched === null) {
      const reason = `Workspace ${target.name} was not found in WSL distribution ${wsl.distro}. Check WSL distribution or map hostId=Distro in Settings.`
      return wsl.explicit
        ? { kind: 'done', focus: { kind: 'diagnostic', workspaceId: target.workspaceId, name: target.name, hostLabel, reason } }
        : { kind: 'fallback', reason }
    }
    const hostId = target.hostId ?? `wsl:${wsl.distro}`
    const focus = toRemoteWorktree(matched.focus, hostId)
    const siblings = matched.siblings.map((entry) => toRemoteWorktree(entry, hostId))
    return { kind: 'done', focus: { kind: 'wsl', distro: wsl.distro, hostKey: `wsl:${wsl.distro}`, hostLabel, focus, worktrees: [focus, ...siblings] } }
  } catch (e) {
    const reason = `Could not query WSL distribution ${wsl.distro}: ${errorMessage(e)}`
    return { kind: 'done', focus: { kind: 'diagnostic', workspaceId: target.workspaceId, name: target.name, hostLabel, reason } }
  }
}

function diagnosticFocus(workspaceId: string, name: string, hostId: string | null, reason: string): ResolvedRemoteFocus {
  return { kind: 'diagnostic', workspaceId, name, hostLabel: hostId ? `Remote: ${hostId}` : 'Remote', reason }
}

function combineFallback(fallback: string | null, discoveryError: string | null, hostId: string | null): string {
  if (fallback !== null && discoveryError !== null) return `${fallback} Remote host discovery also failed: ${discoveryError}`
  if (discoveryError !== null) return discoveryError
  if (fallback !== null) return fallback
  return hostId !== null ? `Remote host ${hostId} has no SSH mapping. Map ${hostId}=user@host in Remote hosts settings.` : UNBRIDGED_REASON
}

async function resolveListedRemote(
  exec: Exec,
  cache: HostCache,
  remoteRows: ListedWorkspace[],
  row: ListedWorkspace,
  remoteMapping: RemoteHostMapping,
  fallbackReason: string | null
): Promise<ResolvedRemoteFocus> {
  const hostId = row.hostId ?? null
  const resolved = await resolveRemoteHost(exec, cache, remoteMapping, hostId)
  if (resolved.kind === 'ssh' || resolved.kind === 'environment') {
    const sameHost = remoteRows.filter((w) => w.hostId === row.hostId).map(listedToRemote)
    const focus = listedToRemote(row)
    return { kind: 'ssh', target: resolved.target, hostKey: resolved.hostKey, hostLabel: resolved.hostLabel, focus, worktrees: siblingsOf(sameHost, focus) }
  }
  const reason = resolved.kind === 'disconnected'
    ? resolved.reason
    : combineFallback(fallbackReason, resolved.kind === 'error' ? resolved.reason : null, hostId)
  return diagnosticFocus(row.id, row.name, hostId, reason)
}

async function resolveUnlistedRemote(
  exec: Exec,
  cache: HostCache,
  context: { workspaceId: string; name: string },
  remoteMapping: RemoteHostMapping,
  fallbackReason: string | null
): Promise<ResolvedRemoteFocus> {
  const paired = await resolvePairedEnvironmentFocus(exec, cache, remoteMapping, context.workspaceId, null)
  if (paired.kind === 'resolved') {
    const { target, hostKey, hostLabel, focus: matchFocus, siblings } = paired.match
    const focus = toRemoteWorktree(matchFocus, hostKey)
    return { kind: 'ssh', target, hostKey, hostLabel, focus, worktrees: [focus, ...siblings.map((e) => toRemoteWorktree(e, hostKey))] }
  }
  const reason = paired.kind === 'diagnostic'
    ? paired.reason
    : combineFallback(fallbackReason, paired.kind === 'discovery_error' ? paired.reason : null, null)
  return diagnosticFocus(context.workspaceId, context.name, null, reason)
}

/** Resolves a focused non-local workspace via WSL bridge, explicit SSH host, or paired Orca environment. */
export async function resolveRemoteFocus(
  exec: Exec,
  cache: HostCache,
  workspaces: ListedWorkspace[],
  context: FocusContext,
  config: Pick<Settings, 'wslDistro' | 'remoteHosts'>
): Promise<ResolvedRemoteFocus> {
  const remoteRows = workspaces.filter((w) => w.kind === 'worktree' && isNonLocalWorkspace(w))
  const row = findById(remoteRows, context.workspaceId)
  const name = row?.name ?? (nonEmptyString(context.displayName) ?? context.workspaceId)
  const hostId = row?.hostId ?? null
  const remoteMapping = parseRemoteHostMapping(config.remoteHosts)
  const hasExplicitRemote = row !== null && hostId !== null && lookupRemoteHost(remoteMapping, [hostId]) !== null
  const wslAttempt = await attemptWslFocus(exec, pickWslDistro(parseWslMapping(config.wslDistro), hostId), {
    workspaceId: context.workspaceId, name, hostId
  }, hasExplicitRemote)
  if (wslAttempt.kind === 'done') return wslAttempt.focus
  return row !== null
    ? resolveListedRemote(exec, cache, remoteRows, row, remoteMapping, wslAttempt.reason)
    : resolveUnlistedRemote(exec, cache, { workspaceId: context.workspaceId, name }, remoteMapping, wslAttempt.reason)
}
