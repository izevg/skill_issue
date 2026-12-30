import assert from 'node:assert/strict'
import { mockHost, mount, test } from 'orca/testing'
import * as panel from './src/panel'
import { healthInfo, tokenStats, type Dashboard, type Session, type Skill } from './src/protocol'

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

test('Health groups the native catalog and shows the reviewed evidence', async () => {
  const rendered = await mount(panel, { host: mockHost({
    requests: {
      'skill-issue.dashboard': { ...dashboard, governance },
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': [skill]
    }
  }) })
  const grouping = { type: 'Select', label: 'Group skills by' }
  const role = { type: 'Collapsible', label: 'reviewer (1)' }

  await rendered.select({ type: 'Tabs', label: 'Dashboard views' }, 'health')
  await rendered.select(grouping, 'role')
  await rendered.toggle(role)
  const selected = rendered.valueOf(grouping)
  const evidence = rendered.find({ type: 'Badge', text: 'Replay verified' })
  const refresh = rendered.find({ type: 'Callout', label: 'Refresh required' })
  await rendered.unmount()

  assert.equal(selected, 'role')
  assert.ok(evidence)
  assert.ok(refresh)
  assert.deepEqual(rendered.errors, [])
  assert.deepEqual(rendered.warnings, [])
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
  const latency = rendered.find({ type: 'Text', text: '1.5 / 4 ms' })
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
