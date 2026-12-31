import assert from 'node:assert/strict'
import { mockHost, mount, test } from 'orca/testing'
import * as panel from './src/panel'
import { healthInfo, parseSession, tokenStats, type Dashboard, type Session, type Skill } from './src/protocol'

const session: Session = {
  key: 'session', pk: 'session', harness: 'codex', host: 'host', child: null, worktree: '/fixture', generation: 1,
  standing: 'idle', counts: { delivered: 0, recommended: 1, load_requested: 0, unknown: 0, stale: 0 },
  lastEvent: null, saved: 0
}

const skill: Skill = {
  root: 'global', id: 'inspect-worktree', standing: 'recommended', reason: 'Matches the current task.',
  probability: 7500, coherence: null, tier: null, pinned: false, muted: false
}

const dashboard: Dashboard = {
  workspaceId: 'fixture', focusedWorkspaceId: 'fixture', name: 'Fixture worktree', sessions: [session],
  worktrees: ['Fixture worktree: 1 session', 'Staging: 0 sessions'],
  worktreeItems: [
    { id: 'fixture', name: 'Fixture worktree', path: '/fixture', sessionCount: 1, focused: true },
    { id: 'staging', name: 'Staging', path: '/staging', sessionCount: 0, focused: false }
  ],
  uiUrl: 'http://127.0.0.1:45123',
  health: '', metrics: '',
  healthInfo: healthInfo({ indexed_skills: 12, issue_count: 2, circuit_breaker: 'closed', model_pin: 'fixture@1.0.0',
    p50_ms: 1.5, p95_ms: 4 }),
  tokenStats: tokenStats({ scorer_tokens_est: 0 })
}

const governance: Dashboard['governance'] = {
  blockers: 1,
  collisions: [{ left: 'global / extract', right: 'global / transform', relation: 'Alternative', overlap: 62.5 }],
  warnings: 2,
  uniqueFiles: 1,
  overlay: {
    enabled: true, active: 1, quarantined: 1, refreshRequired: true,
    evidence: { operator_reviewed_untested: 0, local_replay_verified: 1, stale_unverified: 0 },
    entries: [{ namespace: 'global', skill: 'global / transform', code: 'TEXT_DIGEST_MISMATCH',
      message: 'The live digest changed.' }]
  },
  skills: [{
    root: 'global', id: 'extract', name: 'extract', domain: 'data', roles: ['reviewer'],
    scope: 'global', severity: 'Healthy', overlay: 'Active', evidence: 'local_replay_verified'
  }]
}

test('Health groups the native catalog with segmented controls and shows reviewed evidence', async () => {
  const rendered = await mount(panel, { host: mockHost({
    requests: {
      'skill-issue.dashboard': { ...dashboard, governance },
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': [skill]
    }
  }) })
  const roleButton = { type: 'Button', text: 'Role' }
  const role = { type: 'Collapsible', label: 'reviewer (1)' }

  await rendered.select({ type: 'Tabs', label: 'Dashboard views' }, 'health')
  await rendered.press(roleButton)
  await rendered.toggle(role)
  const stratification = rendered.find({ type: 'Table', label: 'Library stratification' })
  const evidence = rendered.find({ type: 'Badge', text: 'Replay verified' })
  const refresh = rendered.find({ type: 'Callout', label: 'Refresh required' })
  await rendered.unmount()

  assert.ok(stratification)
  assert.ok(evidence)
  assert.ok(refresh)
  assert.deepEqual(rendered.errors, [])
  assert.deepEqual(rendered.warnings, [])
})

test('Sessions collapses inactive skills into a closed table and reveals row identities when expanded', async () => {
  const resumeUnknown: Skill = {
    root: 'global', id: 'resume-null-skill', standing: 'unknown', reason: null,
    probability: null, coherence: null, tier: null, pinned: false, muted: false
  }
  const highScoreUnknown: Skill = {
    root: 'global', id: 'high-score-unknown', standing: 'unknown', reason: 'abstain',
    probability: 9200, coherence: null, tier: null, pinned: false, muted: false
  }
  const discoveredSkill: Skill = {
    root: 'global', id: 'discovered-idle', standing: 'discovered', reason: 'abstain',
    probability: 100, coherence: null, tier: 'abstain', pinned: false, muted: false
  }
  const rendered = await mount(panel, { host: mockHost({
    requests: {
      'skill-issue.dashboard': { ...dashboard, governance },
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': [resumeUnknown, highScoreUnknown, discoveredSkill, skill]
    }
  }) })
  const toggle = { type: 'Collapsible', label: 'Abstained / inactive (3)' }
  const tableSelector = { type: 'Table', label: 'Abstained or inactive skills' }

  const primarySkill = rendered.find({ type: 'Text', text: 'inspect-worktree' })
  const beforeExpand = rendered.find(tableSelector)
  await rendered.toggle(toggle)
  const afterExpand = rendered.find(tableSelector)
  const rows = (afterExpand?.props.rows as Array<{ cells: Record<string, string> }> | undefined) ?? []
  await rendered.unmount()

  assert.ok(primarySkill)
  assert.equal(beforeExpand, null)
  assert.deepEqual(
    rows.map(row => [row.cells.skill, row.cells.state]),
    [['high-score-unknown', 'Unknown'], ['discovered-idle', 'Discovered'], ['resume-null-skill', 'Unknown']]
  )
  assert.deepEqual(rendered.errors, [])
  assert.deepEqual(rendered.warnings, [])
})

test('Health renders a compact disabled overlay row without zero-count evidence badges', async () => {
  const offOverlay = {
    ...governance,
    blockers: 0,
    collisions: [],
    overlay: {
      enabled: false, active: 0, quarantined: 0, refreshRequired: false,
      evidence: { operator_reviewed_untested: 0, local_replay_verified: 0, stale_unverified: 0 },
      entries: []
    }
  }
  const rendered = await mount(panel, { host: mockHost({
    requests: {
      'skill-issue.dashboard': { ...dashboard, governance: offOverlay },
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': [skill]
    }
  }) })

  await rendered.select({ type: 'Tabs', label: 'Dashboard views' }, 'health')
  const compactOff = rendered.find({ type: 'Text', text: 'Alias overlay · Off' })
  const zeroBadge = rendered.find({ type: 'Badge', text: 'Reviewed (untested) 0' })
  await rendered.unmount()

  assert.ok(compactOff)
  assert.equal(zeroBadge, null)
  assert.deepEqual(rendered.errors, [])
  assert.deepEqual(rendered.warnings, [])
})

test('Sessions computes its savings rate from the selected session baseline regardless of global 24h baseline', async () => {
  const sessionA = parseSession({
    session_pk: 'a', harness_id: 'codex', host_session_id: 'host', worktree_path: '/fixture',
    context_generation: 1, net_tokens_saved_est: 7094, static_baseline_est: 7200
  })
  const rendered = await mount(panel, { host: mockHost({
    requests: {
      'skill-issue.dashboard': {
        ...dashboard,
        sessions: [sessionA],
        tokenStats: tokenStats({ net_tokens_saved_est: 14188, static_baseline_est: 14400 })
      },
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': [skill]
    }
  }) })

  const rate = rendered.find({ type: 'Text', text: '98.5%' })
  const wrongRate = rendered.find({ type: 'Text', text: '49.3%' })
  const caption = rendered.find({ type: 'Text', text: '7.1K of 7.2K baseline' })
  await rendered.unmount()

  assert.ok(rate)
  assert.equal(wrongRate, null)
  assert.ok(caption)
})

test('Sessions suppresses the session savings ring when the selected session has no same-scope baseline', async () => {
  const sessionWithoutBaseline: Session = { ...session, saved: 7094, baseline: null }
  const rendered = await mount(panel, { host: mockHost({
    requests: {
      'skill-issue.dashboard': {
        ...dashboard,
        sessions: [sessionWithoutBaseline],
        tokenStats: tokenStats({ net_tokens_saved_est: 14188, static_baseline_est: 14400 })
      },
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': [skill]
    }
  }) })

  const ringHeading = rendered.find({ type: 'Text', text: 'Session savings' })
  await rendered.unmount()

  assert.equal(ringHeading, null)
})

test('Opening the panel applies its deferred background update', async () => {
  let rows = [skill]
  const reads: string[] = []
  const host = mockHost({
    requests: {
      'skill-issue.dashboard': dashboard,
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': () => { reads.push(rows[0].id); return rows }
    }
  })
  const rendered = await mount(panel, { host, visible: false })
  const updated = { type: 'Progress', label: 'Relevance 40%' }
  rows = [{ ...skill, probability: 4000 }]

  await rendered.post('skill-issue.changed', { focusChanged: false })
  const hidden = rendered.find(updated)
  const readsWhileHidden = reads.length
  await rendered.setVisible(true)
  const visible = rendered.find(updated)
  await rendered.unmount()

  assert.equal(hidden, null)
  assert.equal(readsWhileHidden, 1)
  assert.equal(visible?.props.value, 40)
})

test('The connected panel renders every native tab and opens read-only actions', async () => {
  const handoffUrl = `${dashboard.uiUrl}/#bootstrap=one-time-token`
  const host = mockHost({
    requests: {
      'skill-issue.dashboard': input => input?.workspaceId === 'staging'
        ? { ...dashboard, workspaceId: 'staging', name: 'Staging', sessions: [] }
        : dashboard,
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': [skill],
      'skill-issue.control': '# Inspect the focused worktree',
      'skill-issue.web-url': handoffUrl,
      'skill-issue.lookup': {
        query: 'svg transitions', ranker: 'systemone', mode: 'live', latencyMs: 42,
        hits: [{ root: 'global', id: 'motion-router', description: 'UI motion guidance',
          probability: 9600, tier: 'required', ranker: 'systemone' }]
      },
      'skill-issue.doctor': 'SQLite: healthy.',
      'skill-issue.configure': settings => settings
    }
  })
  const rendered = await mount(panel, { host })
  const tabs = { type: 'Tabs', label: 'Dashboard views' }

  const relevance = rendered.find({ type: 'Progress', label: 'Relevance 75%' })
  await rendered.press({ type: 'Button', text: 'Preview' })
  const preview = rendered.find({ type: 'CodeView', label: 'Preview: inspect-worktree' })
  await rendered.press({ type: 'IconButton', label: 'Close' })
  await rendered.type({ type: 'Input', label: 'Prompt' }, 'svg transitions')
  await rendered.press({ type: 'Button', text: 'Score prompt' })
  const lookupHit = rendered.find({ type: 'Progress', label: 'Score 96%' })
  await rendered.select(tabs, 'worktrees')
  await rendered.press({ type: 'ListItem', label: 'Staging' })
  const backButton = rendered.find({ type: 'Button', text: 'Back to focused' })
  await rendered.press({ type: 'Button', text: 'Back to focused' })
  await rendered.press({ type: 'Button', text: 'Run doctor' })
  await rendered.press({ type: 'Button', text: 'Web UI' })
  const latency = rendered.find({ type: 'Text', text: 'p50 1.5 ms · p95 4 ms' })
  const report = rendered.find({ type: 'CodeView', label: 'Doctor report' })
  await rendered.select(tabs, 'settings')
  await rendered.press({ type: 'Button', text: 'Save settings' })
  const confirmation = rendered.find({ type: 'Callout', label: 'Settings saved.' })

  assert.equal(relevance?.props.value, 75)
  assert.equal(preview?.props.code, '# Inspect the focused worktree')
  assert.deepEqual(host.callsOf('shell.openExternal'), [{ url: handoffUrl }])
  assert.equal(lookupHit?.props.value, 96)
  assert.ok(backButton)
  assert.ok(latency)
  assert.equal(report?.props.code, 'SQLite: healthy.')
  assert.equal(confirmation?.props.tone, 'success')
  assert.deepEqual(rendered.errors, [])
  assert.deepEqual(rendered.warnings, [])
  assert.deepEqual(rendered.refusals, [])
})

test('Remote worktree renders host badge, disables local Web UI, and surfaces unmapped settings guidance', async () => {
  const rendered = await mount(panel, { host: mockHost({
    requests: {
      'skill-issue.dashboard': {
        ...dashboard, uiUrl: '', hostLabel: 'SSH: dev@mybox', remote: true,
        remoteNotice: 'Remote host ssh:mybox is disconnected.'
      },
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest', wslDistro: '', remoteHosts: '' },
      'skill-issue.session': [skill]
    }
  }) })

  const hostBadge = rendered.find({ type: 'Badge', text: 'SSH: dev@mybox' })
  const webUi = rendered.find({ type: 'Button', text: 'Web UI' })
  const notice = rendered.find({ type: 'Callout', label: 'Remote worktree unavailable' })
  await rendered.press({ type: 'Button', text: 'Open Settings' })
  const wslInput = rendered.find({ type: 'Input', label: 'WSL distribution (paired server)' })
  await rendered.unmount()

  assert.ok(hostBadge)
  assert.equal(webUi?.props.disabled, true)
  assert.ok(notice)
  assert.ok(wslInput)
  assert.deepEqual(rendered.errors, [])
  assert.deepEqual(rendered.warnings, [])
})

async function submitSettings(wsl: string, remote: string) {
  const savedPayloads: unknown[] = []
  const rendered = await mount(panel, { host: mockHost({
    requests: {
      'skill-issue.dashboard': dashboard,
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest', wslDistro: '', remoteHosts: '' },
      'skill-issue.session': [skill],
      'skill-issue.configure': input => { savedPayloads.push(input); return input }
    }
  }) })
  await rendered.select({ type: 'Tabs', label: 'Dashboard views' }, 'settings')
  await rendered.type({ type: 'Input', label: 'WSL distribution (paired server)' }, wsl)
  await rendered.type({ type: 'Input', label: 'Remote hosts (SSH mapping)' }, remote)
  await rendered.press({ type: 'Button', text: 'Save settings' })
  return { rendered, savedPayloads }
}

test('Settings rejects invalid WSL and remote host mappings inline without saving', async () => {
  const { rendered, savedPayloads } = await submitSettings('local=Ubuntu', 'ssh:box=-oProxyCommand=evil')
  const wslAlert = rendered.find({ type: 'Callout', label: 'Invalid WSL distribution' })
  const sshAlert = rendered.find({ type: 'Callout', label: 'Invalid remote hosts' })
  await rendered.unmount()

  assert.ok(wslAlert)
  assert.ok(sshAlert)
  assert.deepEqual(savedPayloads, [])
  assert.deepEqual(rendered.errors, [])
  assert.deepEqual(rendered.warnings, [])
})

test('Settings saves valid WSL and remote host mappings', async () => {
  const { rendered, savedPayloads } = await submitSettings('Ubuntu', 'ssh:box=dev@box.internal')
  const saved = rendered.find({ type: 'Callout', label: 'Settings saved.' })
  await rendered.unmount()

  assert.ok(saved)
  assert.deepEqual(savedPayloads, [{
    binary: 'skill-issue', setup: 'suggest', wslDistro: 'Ubuntu', remoteHosts: 'ssh:box=dev@box.internal'
  }])
  assert.deepEqual(rendered.errors, [])
  assert.deepEqual(rendered.warnings, [])
})
