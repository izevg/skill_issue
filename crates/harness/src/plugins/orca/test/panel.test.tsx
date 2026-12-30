import { test } from 'node:test'
import { assert, mockHost, mount } from 'orca/testing'
import Panel, { setup } from '../plugin/src/panel'
import { healthInfo, parseSession, parseSkills, tokenStats, type Control, type Dashboard } from '../plugin/src/protocol'

const base = { harness_id: 'codex', host_session_id: 'host', worktree_path: '/worktree', context_generation: 7 }
const sessions = [
  parseSession({ ...base, session_pk: 's1' }),
  parseSession({ ...base, session_pk: 's2', child_id_opt: 'worker' }),
]
const skill = { scope_root_id: `project:${'a'.repeat(64)}`, skill_id: 'sql-opt', delivery_state: 'recommended' }
const selector = { type: 'Select', label: 'Session' }
const controls = { type: 'Button', text: /^(Preview|Pin|Mute)$/ }

function panelFixture(binding: Record<string, unknown> = skill) {
  const reads: string[] = []
  const mutations: Control[] = []
  const data: Dashboard = {
    workspaceId: 'w1', name: 'Local', sessions, worktrees: [], health: '', metrics: '',
    uiUrl: 'http://127.0.0.1:45123', healthInfo: healthInfo({}), tokenStats: tokenStats({})
  }
  const host = mockHost({
    requests: {
      'skill-issue.dashboard': data,
      'skill-issue.settings': { binary: 'skill-issue', setup: 'suggest' },
      'skill-issue.session': ({ key }) => {
        reads.push(key)
        return parseSkills({ skills: [binding] })
      },
      'skill-issue.control': input => {
        mutations.push(input)
        return 'Session skill updated.'
      },
    },
  })
  return { reads, mutations, view: mount({ default: Panel, setup }, { host }) }
}

test('Orca panel leaves skill controls unavailable when several sessions share a worktree', async t => {
  // Arrange
  const { reads, view } = panelFixture()
  const panel = await view
  t.after(() => panel.unmount())

  // Act
  const selection = panel.valueOf(selector)
  const available = panel.findAll(controls)

  // Assert
  assert.equal(selection, 'none')
  assert.deepEqual(available, [])
  assert.deepEqual(reads, [])
})

test('Orca panel removes every skill control when the concrete selection is cleared', async t => {
  // Arrange
  const { view } = panelFixture()
  const panel = await view
  t.after(() => panel.unmount())
  await panel.select(selector, 'session-1')

  // Act
  await panel.select(selector, 'none')
  const available = panel.findAll(controls)

  // Assert
  assert.deepEqual(available, [])
})

test('Orca panel sends a control for the selected child tuple and generation', async t => {
  // Arrange
  const { view, mutations } = panelFixture()
  const panel = await view
  t.after(() => panel.unmount())
  const key = sessions[1].key
  await panel.select(selector, 'session-1')

  // Act
  await panel.press({ type: 'Button', text: 'Pin' })

  // Assert
  assert.deepEqual(mutations, [{
    workspaceId: 'w1', key, generation: 7, root: skill.scope_root_id,
    skill: 'sql-opt', action: 'pin', enabled: true,
  }])
})

test('A resumed muted unknown binding exposes its routing reason and guarded Unmute action', async t => {
  // Arrange
  const binding = { ...skill, delivery_state: 'unknown', muted: true, last_reason: 'muted_by_operator' }
  const { view, mutations } = panelFixture(binding)
  const panel = await view
  t.after(() => panel.unmount())
  await panel.select(selector, 'session-1')
  const table = { type: 'Table', label: 'Abstained or inactive skills' }

  // Act
  await panel.toggle({ type: 'Collapsible', label: 'Abstained / inactive (1)' })
  const rows = panel.find(table)?.props.rows as Array<{ key: string }>
  await panel.selectRows(table, [rows[0].key])
  const reason = panel.find({ type: 'Text', text: binding.last_reason })
  const preview = panel.find({ type: 'Button', text: 'Preview' })
  const pin = panel.find({ type: 'Button', text: 'Pin' })
  await panel.press({ type: 'Button', text: 'Unmute' })

  // Assert
  assert.ok(reason)
  assert.ok(preview)
  assert.ok(pin)
  assert.deepEqual(mutations, [{
    workspaceId: 'w1', key: sessions[1].key, generation: 7, root: skill.scope_root_id,
    skill: 'sql-opt', action: 'mute', enabled: false,
  }])
  assert.deepEqual(panel.errors, [])
  assert.deepEqual(panel.warnings, [])
})
