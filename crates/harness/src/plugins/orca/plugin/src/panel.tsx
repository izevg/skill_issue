import { atom, Badge, Button, Callout, Input, plugin, read, Row, Select, set, Stack, Text, type PanelContext } from 'orca'
import { controlTarget, errorMessage, preferredKey, selectedSession, type Control, type Dashboard, type Session, type Skill } from './protocol'

const dashboard = atom<Dashboard | null>(null)
const selection = atom('')
const skills = atom<Skill[]>([])
const message = atom('')
const failure = atom('')
const busy = atom(false)
const loading = atom(true)
const binary = atom('skill-issue')
const setupMode = atom<'suggest' | 'off'>('suggest')
const harness = atom('codex')
let revision = 0

function clearSelection() {
  set(selection, '')
  set(skills, [])
}

async function loadSession(data: Dashboard, key: string, request: number): Promise<void> {
  const active = selectedSession(data.sessions, key)
  clearSelection()
  if (!active) return
  set(selection, key)
  const rows = await plugin.request('skill-issue.session', { workspaceId: data.workspaceId, key })
  if (request !== revision) return
  set(skills, rows)
}

function resetFocus() {
  set(dashboard, null)
  set(message, '')
  clearSelection()
}

async function refresh(focusChanged = false): Promise<void> {
  const request = ++revision
  const previous = read(dashboard)
  const key = read(selection)
  if (focusChanged) resetFocus()
  try {
    const data = await plugin.request('skill-issue.dashboard')
    if (request !== revision) return
    set(dashboard, data)
    set(failure, '')
    const remembered = data?.workspaceId === previous?.workspaceId ? key : ''
    clearSelection()
    if (data) await loadSession(data, preferredKey(data.sessions, remembered), request)
  } catch (error) {
    if (request === revision) {
      clearSelection()
      set(failure, errorMessage(error))
    }
  } finally {
    if (request === revision) set(loading, false)
  }
}

async function pick(key: string): Promise<void> {
  const data = read(dashboard)
  if (!data) return
  set(message, '')
  const request = ++revision
  try {
    await loadSession(data, key, request)
  } catch (error) {
    if (request === revision) set(failure, errorMessage(error))
  }
}

async function action(run: () => Promise<string>): Promise<void> {
  set(busy, true)
  set(message, '')
  try {
    set(message, await run())
  } catch (error) {
    set(message, errorMessage(error))
  } finally {
    set(busy, false)
  }
}

async function control(skill: Skill, operation: Control['action'], enabled: boolean): Promise<void> {
  const target = controlTarget(read(dashboard), read(selection), read(busy))
  if (!target) return
  await action(async () => {
    const result = await plugin.request('skill-issue.control', {
      ...target, root: skill.root, skill: skill.id, action: operation, enabled
    })
    if (operation !== 'preview') await refresh()
    return result
  })
}

export function setup(ctx: PanelContext) {
  ctx.subscriptions.push(plugin.on('skill-issue.changed', ({ focusChanged }) => refresh(focusChanged)))
  refresh()
  plugin.request('skill-issue.settings').then(config => {
    set(binary, config.binary)
    set(setupMode, config.setup)
  }).catch(error => set(message, errorMessage(error)))
}

function describeSession(session: Session): string {
  const identity = [session.harness, session.host.slice(0, 12), session.child].filter(Boolean).join(' / ')
  const timestamp = session.lastEvent === null ? '' : new Date(session.lastEvent).toLocaleString()
  return [identity, session.standing, timestamp].filter(Boolean).join(' · ')
}

function percent(bps: number | null): string {
  return bps === null ? 'unknown' : `${bps / 100}%`
}

function SkillRow({ skill, disabled }: { skill: Skill; disabled: boolean }) {
  return <Stack gap="xs">
    <Row gap="xs"><Text>{skill.id}</Text><Badge>{skill.standing}</Badge></Row>
    <Text muted>{skill.reason ?? 'Routing reason unavailable'}</Text>
    <Text muted>Relevance {percent(skill.probability)} · Coherence {percent(skill.coherence)} · Tier {skill.tier ?? 'unknown'}</Text>
    <Row gap="xs" wrap>
      <Button disabled={disabled} onPress={() => control(skill, 'preview', false)}>Load preview</Button>
      <Button disabled={disabled} onPress={() => control(skill, 'pin', !skill.pinned)}>{skill.pinned ? 'Unpin' : 'Pin'}</Button>
      <Button disabled={disabled} onPress={() => control(skill, 'mute', !skill.muted)}>{skill.muted ? 'Unmute' : 'Mute'}</Button>
    </Row>
  </Stack>
}

function SessionPicker({ sessions, session }: { sessions: Session[]; session: Session | null }) {
  const choices = sessions.map((row, index) => ({ row, value: `session-${index}`, label: describeSession(row) }))
  const empty = { value: 'none', label: 'Select a session' }
  const value = choices.find(choice => choice.row === session)?.value ?? empty.value
  const options = choices.map(({ value, label }) => ({ value, label }))
  return <Select label="Session" options={[empty, ...options]} value={value}
    onChange={choice => pick(choices.find(entry => entry.value === choice)?.row.key ?? '')} />
}

function Sessions({ data }: { data: Dashboard }) {
  const key = read(selection)
  const session = selectedSession(data.sessions, key)
  const disabled = controlTarget(data, key, read(busy)) === null
  return <Stack gap="sm">
    <Text>{data.name}</Text>
    <SessionPicker sessions={data.sessions} session={session} />
    {session && <Badge>{describeSession(session)}</Badge>}
    {session?.counts.delivered != null && <Text>Delivered {session.counts.delivered} · Recommended {session.counts.recommended}
      {' · Load requested '}{session.counts.load_requested}{' · Unknown '}{session.counts.unknown}{' · Stale '}{session.counts.stale}</Text>}
    {session?.saved != null && <Text>Session tokens saved: {session.saved}</Text>}
    {read(skills).map(skill => <SkillRow key={JSON.stringify([skill.root, skill.id])}
      skill={skill} disabled={disabled} />)}
    {session && !read(skills).length && <Text muted>No skills tracked for this session.</Text>}
    <Text>{data.health}</Text>
    <Text>{data.metrics}</Text>
    {data.worktrees.map((entry, index) => <Text key={index} muted>{entry}</Text>)}
  </Stack>
}

async function saveSettings(): Promise<string> {
  const saved = await plugin.request('skill-issue.configure', { binary: read(binary), setup: read(setupMode) })
  set(binary, saved.binary)
  set(setupMode, saved.setup)
  return 'Settings saved.'
}

function QuickActions() {
  const disabled = read(busy)
  const supported = ['antigravity', 'claude', 'codex', 'cursor', 'hermes', 'kimi', 'openclaw', 'opencode', 'pi', 'qoder', 'zcode']
  return <Stack gap="sm">
    <Row gap="xs" wrap>
      <Button disabled={disabled} onPress={() => refresh()}>Refresh</Button>
      <Button disabled={disabled} onPress={() => action(() => plugin.request('skill-issue.doctor'))}>Run doctor</Button>
    </Row>
    <Select label="Setup harness" value={read(harness)} options={supported.map(value => ({ value, label: value }))}
      onChange={value => set(harness, value)} />
    <Button disabled={disabled} onPress={() => action(() => plugin.request('skill-issue.setup', { harness: read(harness) }))}>
      Plan project setup
    </Button>
    <Input label="skill-issue executable" value={read(binary)} onChange={value => set(binary, value)} />
    <Select label="Before local agent launch" value={read(setupMode)}
      options={[{ value: 'suggest', label: 'Suggest hook setup' }, { value: 'off', label: 'Off' }]}
      onChange={value => set(setupMode, value === 'off' ? 'off' : 'suggest')} />
    <Button disabled={disabled} onPress={() => action(saveSettings)}>Save settings</Button>
  </Stack>
}

export default function Panel() {
  const data = read(dashboard)
  const error = read(failure)
  return <Stack gap="md">
    {error && <Callout tone="warning" title="Dashboard unavailable">{error}</Callout>}
    {data && !error && <Sessions data={data} />}
    {!data && !error && <Text muted>{read(loading) ? 'Reading local status…' : 'Focus a local worktree.'}</Text>}
    <QuickActions />
    {read(message) && <Text>{read(message)}</Text>}
  </Stack>
}
