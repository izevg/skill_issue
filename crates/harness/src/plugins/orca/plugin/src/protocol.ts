import { arrayField, integer, nonempty, record } from './wire/fields'
import type { Governance } from './governance/report'

export { record } from './wire/fields'

type DeliveryCounts = Record<'recommended' | 'load_requested' | 'delivered' | 'unknown' | 'stale', number | null>

export type Session = {
  key: string
  pk: string
  harness: string
  host: string
  child: string | null
  worktree: string
  generation: number
  standing: string
  counts: DeliveryCounts
  lastEvent: number | null
  saved: number | null
  baseline?: number | null
}

export type Skill = {
  root: string
  id: string
  standing: string
  reason: string | null
  probability: number | null
  coherence: number | null
  tier: string | null
  pinned: boolean
  muted: boolean
}

type HealthInfo = {
  indexedSkills: number | null
  issueCount: number | null
  circuitBreaker: string
  modelPin: string | null
  p50Ms: number | null
  p95Ms: number | null
}

type TokenStats = {
  saved: number | null
  baseline: number | null
  recommendations: number | null
  loads: number | null
  scorer: number | null
}

export type WorktreeSummary = {
  id: string
  name: string
  path: string
  sessionCount: number
  focused: boolean
}

export type LookupHit = {
  root: string
  id: string
  description: string
  probability: number | null
  tier: string | null
  ranker: string | null
}

export type LookupResult = {
  query: string
  ranker: string
  mode: string
  latencyMs: number | null
  hits: LookupHit[]
}

export type Dashboard = {
  workspaceId: string
  focusedWorkspaceId?: string
  name: string
  sessions: Session[]
  worktrees: string[]
  worktreeItems?: WorktreeSummary[]
  health: string
  metrics: string
  uiUrl: string
  healthInfo: HealthInfo
  tokenStats: TokenStats
  governance?: Governance | null
  governanceError?: string | null
  hostLabel?: string
  remote?: boolean
  remoteNotice?: string
}

type Selection = { workspaceId: string; key: string }
export type Control = Selection & {
  generation: number
  root: string
  skill: string
  action: 'preview' | 'pin' | 'mute'
  enabled: boolean
}

export type Settings = {
  binary: string
  setup: 'suggest' | 'off'
  wslDistro: string
  remoteHosts: string
}

export function envelope(value: unknown): Record<string, unknown> {
  const data = record(value)
  if (data.schema_version !== '1') throw new Error('Unsupported skill-issue JSON schema version.')
  return data
}

export function settings(value: unknown): Settings {
  const data = record(value)
  const binary = nonempty(data.binary)?.trim() || 'skill-issue'
  const wslDistro = typeof data.wslDistro === 'string' ? data.wslDistro.trim() : ''
  const remoteHosts = typeof data.remoteHosts === 'string' ? data.remoteHosts.trim() : ''
  return { binary, setup: data.setup === 'off' ? 'off' : 'suggest', wslDistro, remoteHosts }
}

export function segment(value: string): string {
  if (!value || /[^A-Za-z0-9_~.-]/.test(value) || value === '.' || value === '..') {
    throw new Error('Invalid skill-issue API identifier.')
  }
  return value
}

function scopeSegment(value: string): string {
  if (!value || /[^A-Za-z0-9_~.:-]/.test(value) || value === '.' || value === '..') {
    throw new Error('Invalid skill-issue scope identifier.')
  }
  return value
}

export function origin(value: unknown): string {
  const match = typeof value === 'string' && /^http:\/\/127\.0\.0\.1:([1-9][0-9]{0,4})$/.exec(value)
  if (!match || match[0] !== value || Number(match[1]) > 65535) throw new Error('Expected a local skill-issue UI address.')
  return match[0]
}

function childId(value: unknown): string | null {
  if (value === undefined || value === null) return null
  const child = nonempty(value)
  if (child === null) throw new Error('Invalid child session ID.')
  return child
}

export function parseSession(value: unknown): Session {
  const data = record(value)
  const harness = nonempty(data.harness_id)
  const host = nonempty(data.host_session_id)
  const pk = nonempty(data.session_pk)
  const worktree = nonempty(data.worktree_path)
  const generation = integer(data.context_generation)
  if (harness === null || host === null || pk === null || worktree === null || generation === null || generation < 0) {
    throw new Error('Incomplete skill-issue session identity or generation.')
  }
  const child = childId(data.child_id_opt)
  return {
    key: JSON.stringify([harness, host, child]), pk: segment(pk), harness, host, child, worktree, generation,
    standing: nonempty(data.active_phase) ?? 'unknown', counts: deliveryCounts(data.counts),
    lastEvent: integer(data.last_event_at_ms), saved: integer(data.net_tokens_saved_est),
    baseline: integer(data.static_baseline_est)
  }
}

function deliveryCounts(value: unknown): DeliveryCounts {
  const counts = value == null ? {} : record(value)
  return {
    recommended: integer(counts.recommended), load_requested: integer(counts.load_requested),
    delivered: integer(counts.delivered), unknown: integer(counts.unknown), stale: integer(counts.stale)
  }
}

export function parseSessions(data: Record<string, unknown>): Session[] {
  return arrayField(data, 'sessions').map(parseSession)
}

export function selectedSession(sessions: Session[], key: string): Session | null {
  const matches = sessions.filter(session => session.key === key)
  return matches.length === 1 ? matches[0] : null
}

export function preferredKey(sessions: Session[], remembered: string): string {
  if (sessions.length === 1) return sessions[0].key
  return selectedSession(sessions, remembered)?.key ?? ''
}

export function controlTarget(data: Dashboard | null, key: string, busy: boolean) {
  if (data === null || busy) return null
  const session = selectedSession(data.sessions, key)
  return session === null ? null : { workspaceId: data.workspaceId, key: session.key, generation: session.generation }
}

function parseSkill(value: unknown): Skill {
  const data = record(value)
  const root = nonempty(data.scope_root_id)
  const id = nonempty(data.skill_id)
  if (root === null || id === null) throw new Error('Incomplete skill-issue skill identity.')
  return {
    root: scopeSegment(root), id: segment(id), standing: nonempty(data.delivery_state) ?? 'unknown',
    reason: nonempty(data.last_reason), probability: integer(data.last_probability_bps),
    coherence: integer(data.ema_probability_bps), tier: nonempty(data.last_tier),
    pinned: data.pinned === true, muted: data.muted === true
  }
}

export function parseSkills(data: Record<string, unknown>): Skill[] {
  return arrayField(data, 'skills').map(parseSkill)
}

export function skillPath(session: Session, skill: Skill): string {
  return `/api/v1/sessions/${session.pk}/skills/${skillSegment(skill)}`
}

export function previewPath(skill: Skill): string {
  return `/api/v1/skills/${skillSegment(skill)}/preview`
}

function skillSegment(skill: Skill): string {
  return `${skill.root}/${skill.id}`
}

function label(value: unknown): string {
  return nonempty(value) ?? integer(value)?.toString() ?? 'unknown'
}

function latency(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null
}

export function healthInfo(data: Record<string, unknown>): HealthInfo {
  return {
    indexedSkills: integer(data.indexed_skills),
    issueCount: integer(data.issue_count),
    circuitBreaker: label(data.circuit_breaker),
    modelPin: nonempty(data.model_pin),
    p50Ms: latency(data.p50_ms ?? data.latency_p50_ms),
    p95Ms: latency(data.p95_ms ?? data.latency_p95_ms)
  }
}

export function tokenStats(data: Record<string, unknown>): TokenStats {
  return {
    saved: integer(data.net_tokens_saved_est),
    baseline: integer(data.static_baseline_est),
    recommendations: integer(data.runtime_recommendations_est),
    loads: integer(data.loaded_skills_est),
    scorer: integer(data.scorer_tokens_est)
  }
}

export function healthSummary(data: Record<string, unknown>): string {
  return `~/.agents: ${label(data.indexed_skills)} indexed, ${label(data.issue_count)} issues. ` +
    `Scorer: ${label(data.circuit_breaker)} circuit; pin: ${label(data.model_pin)}.`
}

function currentGovernance(data: Dashboard, prior?: Dashboard | null) {
  if (data.governanceError && prior?.workspaceId === data.workspaceId) return prior.governance
  return data.governance
}

export function dashboardFromWorker(data: Dashboard | null, prior?: Dashboard | null): Dashboard | null {
  if (data === null) return null
  return {
    ...data,
    governance: currentGovernance(data, prior),
    focusedWorkspaceId: data.focusedWorkspaceId ?? data.workspaceId,
    worktreeItems: data.worktreeItems ?? [],
    uiUrl: data.uiUrl ?? '',
    healthInfo: data.healthInfo ?? healthInfo({}),
    tokenStats: data.tokenStats ?? tokenStats({})
  }
}

export function canonicalJson(data: unknown): string {
  return JSON.stringify(data, (_key: string, value: unknown) => {
    if (value === null || typeof value !== 'object' || Array.isArray(value)) return value
    const fields = Object.fromEntries(Object.entries(value))
    return Object.fromEntries(Object.keys(fields).sort().map(key => [key, fields[key]]))
  })
}

function eventFrames(buffer: string) {
  const frames = buffer.split(/\r?\n\r?\n/)
  const rest = frames.pop() ?? ''
  if (rest.length > 2 * 1024 * 1024) throw new Error('skill-issue event frame is too large.')
  const events = frames.filter(frame => /^data:/m.test(frame)).map(frame => ({
    id: /^id: *(\d+)\r?$/m.exec(frame)?.[1],
    type: /^event: *([^\r\n]+)\r?$/m.exec(frame)?.[1]
  }))
  return { rest, events }
}

async function eventReader(response: Response) {
  const mediaType = response.headers.get('content-type')?.split(';', 1)[0].trim().toLowerCase()
  if (response.status === 200 && response.body && mediaType === 'text/event-stream') {
    return response.body.pipeThrough(new TextDecoderStream()).getReader()
  }
  await response.body?.cancel()
  throw new Error(`skill-issue event stream unavailable (HTTP ${response.status}).`)
}

export async function consumeEvents(
  response: Response, onOpen: () => void, onEvent: (id: string | undefined) => void
): Promise<boolean> {
  const reader = await eventReader(response)
  let pending = ''
  try {
    onOpen()
    for (;;) {
      const { value, done } = await reader.read()
      if (done) return false
      const { rest, events } = eventFrames(pending + value)
      pending = rest
      for (const { id, type } of events) {
        if (type === 'resync_required') return true
        if (id || type) onEvent(id)
      }
    }
  } finally {
    await reader.cancel()
  }
}

function parseLookupHit(value: unknown): LookupHit {
  const data = record(value)
  const root = nonempty(data.scope_root_id)
  const id = nonempty(data.skill_id)
  if (root === null || id === null) throw new Error('Incomplete skill-issue lookup hit.')
  return {
    root: scopeSegment(root),
    id: segment(id),
    description: nonempty(data.description) ?? '',
    probability: integer(data.score_bps ?? data.probability_bps),
    tier: nonempty(data.tier),
    ranker: nonempty(data.ranker)
  }
}

export function parseLookup(data: Record<string, unknown>, query: string): LookupResult {
  return {
    query,
    ranker: label(data.ranker),
    mode: label(data.method ?? data.mode),
    latencyMs: latency(data.latency_ms),
    hits: arrayField(data, 'results').map(parseLookupHit)
  }
}

export function doctorReport(data: Record<string, unknown>): string {
  if (data.error !== undefined) {
    throw new Error(`Doctor reported ${label(record(data.error).code)}.`)
  }
  const probe = record(data.probe)
  const outcome = [label(probe.status), nonempty(probe.reason) ?? nonempty(probe.mode)].filter(Boolean).join(' · ')
  const store = data.store_healthy === true ? 'healthy' : 'check required'
  const root = data.global_root_present === true ? 'available' : 'missing'
  const harnesses = arrayField(data, 'harnesses').map(record)
  const roots = arrayField(data, 'divergent_skill_roots').map(label)
  return [
    healthSummary(data), `SQLite: ${store}. Scorer probe: ${outcome}.`,
    `Global skill root: ${root}. Installed harnesses: ${harnesses.filter(row => row.installed === true).length}.`,
    ...roots.map(path => `Divergent skill root: ${path}`),
    ...arrayField(data, 'remediation_hints').map(label),
  ].join('\n')
}

export function tokenSummary(data: Record<string, unknown>): string {
  return `Estimated tokens: ${label(data.net_tokens_saved_est)} saved, ${label(data.static_baseline_est)} baseline, ` +
    `${label(data.runtime_recommendations_est)} recommendations, ${label(data.loaded_skills_est)} loads, ` +
    `${label(data.scorer_tokens_est)} scorer.`
}

const USER_ONLY_HARNESSES = new Set(['hermes', 'kimi', 'openclaw'])

export function setupScopeFor(harness: string): 'user' | 'project' {
  return USER_ONLY_HARNESSES.has(harness) ? 'user' : 'project'
}

export function setupGuidance(harness: string, scope: 'user' | 'project', location?: string): string {
  if (scope === 'user') return `Review the user-scope plan with skill-issue setup ${harness} --scope user --plan.`
  return `Review the plan in ${location ?? 'the worktree'} with skill-issue setup ${harness} --scope project --plan.`
}

export function statusBarPayload(data: Dashboard | null) {
  const text = !data ? 'skill-issue' : data.remoteNotice ? 'skill-issue · remote' : `skill-issue · ${data.sessions.length} sessions`
  const tooltip = !data
    ? 'No local worktree focused.'
    : data.remoteNotice
      ? `${data.name}: ${data.remoteNotice}`.slice(0, 256)
      : [...data.worktrees.slice(0, 12), data.health, data.metrics].join('\n').slice(0, 256)
  return { id: 'status', text, tooltip }
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

declare module 'orca' {
  interface PluginRequests {
    'skill-issue.dashboard': { input?: { workspaceId?: string; background?: boolean }; output: Dashboard | null }
    'skill-issue.session': { input: Selection; output: Skill[] }
    'skill-issue.control': { input: Control; output: string }
    'skill-issue.web-url': { output: string }
    'skill-issue.lookup': { input: { workspaceId?: string; query: string }; output: LookupResult }
    'skill-issue.doctor': { output: string }
    'skill-issue.setup': { input: { harness: string }; output: string }
    'skill-issue.settings': { output: Settings }
    'skill-issue.configure': { input: Settings; output: Settings }
  }
  interface PluginPanelEvents {
    'skill-issue.changed': { focusChanged: boolean }
  }
}
