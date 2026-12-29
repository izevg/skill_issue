// @vitest-environment happy-dom

import { act, cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import Panel, { setup } from '../../../src/plugins/orca/plugin/src/panel.tsx';
import { healthInfo, parseSessions, parseSkills, tokenStats } from '../../../src/plugins/orca/plugin/src/protocol.ts';
import producer from '../fixtures/producer-v1.json';
import { Host, mountRequests } from './panel-host.jsx';

const { http: fixture } = producer;
afterEach(cleanup);
afterEach(() => vi.restoreAllMocks());

function sampleDashboard(sessions = [], patch = {}) {
  return {
    workspaceId: 'workspace', name: 'Fixture', sessions, worktrees: [],
    health: 'Scorer closed', metrics: 'unknown saved, unknown baseline, unknown recommendations, unknown loads',
    healthInfo: healthInfo(fixture.health), tokenStats: tokenStats({}), uiUrl: 'http://127.0.0.1:45123', ...patch,
  };
}

async function mountPanel(handlers) {
  mountRequests({
    'skill-issue.settings': () => ({ binary: 'skill-issue', setup: 'suggest' }),
    ...handlers,
  });
  render(<Host Panel={Panel} />);
  await act(async () => setup({ subscriptions: [] }));
  return userEvent.setup();
}

test('Orca panel renders live session counts and pins the explicitly selected child', async () => {
  const sessions = parseSessions(fixture.sessions);
  const child = sessions.findIndex(session => session.child === 'agent');
  const requests = [];
  mountRequests({
    'skill-issue.dashboard': () => ({ workspaceId: 'workspace', name: 'Fixture', sessions,
      worktrees: [], health: 'Scorer closed', metrics: 'Session metrics' }),
    'skill-issue.settings': () => ({ binary: 'skill-issue', setup: 'suggest' }),
    'skill-issue.session': () => parseSkills(fixture.detail),
    'skill-issue.control': payload => { requests.push(payload); return 'Session skill updated.'; },
  });
  render(<Host Panel={Panel} />);
  await act(async () => setup({ subscriptions: [] }));
  const user = userEvent.setup();
  const picker = screen.getByRole('combobox', { name: 'Session' });
  const before = screen.queryByRole('button', { name: 'Pin', exact: true });

  await user.selectOptions(picker, 'session-' + child);
  await user.click(await screen.findByRole('button', { name: 'Pin', exact: true }));

  const expectedSaved = 'Session tokens saved: ' + sessions[child].saved;
  expect(before).toBeNull();
  expect(screen.getByText(expectedSaved).textContent).toBe(expectedSaved);
  expect(screen.getByText(/Delivered 0 · Recommended 1/).textContent).toContain('Stale 0');
  expect(requests).toEqual([{ workspaceId: 'workspace', key: sessions[child].key, generation: 1,
    root: 'global', skill: 'pdf-extract', action: 'pin', enabled: true }]);
});

test('Orca refresh announces the request and updates the timestamp even without new sessions', async () => {
  const pending = Promise.withResolvers();
  const initialTime = Date.now() - 10_000;
  const now = vi.spyOn(Date, 'now').mockReturnValue(initialTime);
  const dashboard = vi.fn().mockReturnValueOnce(sampleDashboard()).mockReturnValueOnce(pending.promise);
  const user = await mountPanel({ 'skill-issue.dashboard': dashboard });
  const actions = within(screen.getByRole('toolbar', { name: 'Panel actions' }));
  const refresh = actions.getByRole('button', { name: 'Refresh' });
  const initial = screen.getByText(/Updated/).querySelector('time').dateTime;
  now.mockReturnValue(initialTime + 10_000);

  await user.click(refresh);
  const loading = {
    spinner: screen.getByRole('status').textContent,
    disabled: refresh.disabled,
    timestamp: screen.queryByText(/Updated/),
  };
  await act(async () => pending.resolve(sampleDashboard()));

  expect(loading).toEqual({ spinner: 'Refreshing status…', disabled: true, timestamp: null });
  expect(refresh.disabled).toBe(false);
  expect(screen.queryByRole('status')).toBeNull();
  expect(screen.getByText(/Updated/).querySelector('time').dateTime).not.toBe(initial);
  expect(dashboard).toHaveBeenCalledTimes(2);
});

test('Orca explains how to start tracking sessions and shows only known accounting values', async () => {
  const user = await mountPanel({ 'skill-issue.dashboard': () => sampleDashboard() });

  const title = screen.getByRole('heading', { name: 'No sessions in this worktree' });
  const guidance = screen.getByText(/Run a prompt in Codex, Claude, Antigravity, or Cursor/);
  const emptyRefreshCount = screen.getAllByRole('button', { name: 'Refresh' }).length;
  await user.click(screen.getByRole('tab', { name: 'Health' }));

  expect(title.textContent).toBe('No sessions in this worktree');
  expect(guidance.textContent).toContain('Tracked skills and token savings appear here automatically.');
  expect(emptyRefreshCount).toBe(1);
  expect(screen.getAllByRole('button', { name: 'Run doctor' })).toHaveLength(1);
  expect(screen.getByText('No completed session accounting yet')).toBeTruthy();
  expect(screen.queryByText(/unknown saved/)).toBeNull();
});

test.each([
  ['open', 'Circuit open', 'Open', 'danger'],
  ['half_open', 'Scorer degraded', 'Half-open', 'warning'],
  ['unknown', 'Scorer unavailable', 'Unavailable', 'neutral'],
  ['constructor', 'Scorer unavailable', 'Unavailable', 'neutral'],
])('Orca presents the %s circuit consistently in the header and Health tab', async (circuit, header, health, tone) => {
  const dashboard = sampleDashboard([], { healthInfo: healthInfo({ ...fixture.health, circuit_breaker: circuit }) });
  const user = await mountPanel({ 'skill-issue.dashboard': () => dashboard });

  await user.click(screen.getByRole('tab', { name: 'Health' }));
  const tab = within(screen.getByRole('tabpanel', { name: 'Health' }));

  expect(screen.getByText(header).dataset.tone).toBe(tone);
  expect(tab.getByText(health).dataset.tone).toBe(tone);
});

test('Orca shows available delivery counts when delivered is missing', async () => {
  const [session] = parseSessions(fixture.sessions);
  session.counts = { delivered: null, recommended: 3, load_requested: 0, unknown: null, stale: 1 };

  await mountPanel({
    'skill-issue.dashboard': () => sampleDashboard([session]),
    'skill-issue.session': () => [],
  });

  expect(screen.getByText('Delivered - · Recommended 3 · Load requested 0 · Unknown - · Stale 1')).toBeTruthy();
});

test('Orca keeps the recovery actions in the toolbar when the dashboard goes offline', async () => {
  const user = await mountPanel({
    'skill-issue.dashboard': () => { throw new Error('Dashboard disconnected'); },
    'skill-issue.doctor': () => 'SQLite: healthy.',
  });
  const toolbar = within(screen.getByRole('toolbar', { name: 'Panel actions' }));

  await user.click(toolbar.getByRole('button', { name: 'Run doctor' }));

  expect(screen.getByText('Dashboard offline')).toBeTruthy();
  expect(screen.getByText('SQLite: healthy.')).toBeTruthy();
  expect(screen.getAllByRole('button', { name: 'Refresh' })).toHaveLength(1);
  expect(screen.getAllByRole('button', { name: 'Run doctor' })).toHaveLength(1);
});

test('Orca tabs show structured details and a dismissible read-only skill preview', async () => {
  const session = parseSessions(fixture.sessions).find(row => row.child === 'agent');
  const skills = parseSkills(fixture.detail);
  const control = vi.fn().mockResolvedValue('# Skill instructions');
  const user = await mountPanel({
    'skill-issue.dashboard': () => sampleDashboard([session], { tokenStats: tokenStats({ scorer_tokens_est: 0 }) }),
    'skill-issue.session': () => skills,
    'skill-issue.control': control,
  });

  await user.click(screen.getByRole('button', { name: 'Preview' }));
  const preview = screen.getByText('# Skill instructions');
  const close = screen.getByRole('button', { name: 'Close' });
  const closePosition = close.compareDocumentPosition(preview);
  await user.click(close);
  const closed = screen.queryByText('# Skill instructions');
  await user.click(screen.getByRole('tab', { name: 'Health' }));
  const health = within(screen.getByRole('tabpanel', { name: 'Health' }));
  const stats = ['Indexed skills', 'Circuit breaker', 'Scorer tokens', 'fixture@1.0.0']
    .map(label => health.getByText(label).textContent);
  await user.click(screen.getByRole('tab', { name: 'Settings' }));
  const settings = within(screen.getByRole('tabpanel', { name: 'Settings' }));
  const harness = settings.getByRole('combobox', { name: 'Setup harness' }).value;
  const executable = settings.getByRole('textbox', { name: 'skill-issue executable' }).value;
  await user.click(screen.getByRole('tab', { name: 'Sessions' }));

  expect(preview.textContent).toBe('# Skill instructions');
  expect(preview.dataset.language).toBe('markdown');
  expect(closePosition & Node.DOCUMENT_POSITION_FOLLOWING).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  expect(closed).toBeNull();
  expect(control).toHaveBeenCalledWith(expect.objectContaining({ action: 'preview', key: session.key }));
  expect(stats).toEqual(['Indexed skills', 'Circuit breaker', 'Scorer tokens', 'fixture@1.0.0']);
  expect(harness).toBe('codex');
  expect(executable).toBe('skill-issue');
  expect(screen.getByRole('tabpanel', { name: 'Sessions' })).toBeTruthy();
});

test('Orca switches to a sibling worktree, returns to focused, and scores a live prompt', async () => {
  const worktreeItems = [
    { id: 'workspace', name: 'Main', path: '/fixture/main', sessionCount: 0, focused: true },
    { id: 'sibling', name: 'Feature', path: '/fixture/feature', sessionCount: 1, focused: false },
  ];
  const lookup = vi.fn().mockResolvedValue({
    query: 'animate svg icon', ranker: 'systemone', mode: 'live', latencyMs: 38,
    hits: [{ root: 'global', id: 'motion-router', description: 'Motion guidance', probability: 9200, tier: 'required', ranker: 'systemone' }],
  });
  const user = await mountPanel({
    'skill-issue.dashboard': input => input?.workspaceId === 'sibling'
      ? sampleDashboard([], { workspaceId: 'sibling', focusedWorkspaceId: 'workspace', name: 'Feature', worktreeItems })
      : sampleDashboard([], { workspaceId: 'workspace', focusedWorkspaceId: 'workspace', name: 'Main', worktreeItems }),
    'skill-issue.lookup': lookup,
  });

  await user.click(screen.getByRole('tab', { name: 'Worktrees' }));
  await user.click(screen.getByRole('button', { name: /Feature/ }));
  const backButton = screen.getByRole('button', { name: 'Back to focused' });
  await user.click(backButton);
  const backAfterReturn = screen.queryByRole('button', { name: 'Back to focused' });
  await user.click(screen.getByRole('tab', { name: 'Test' }));
  await user.type(screen.getByRole('textbox', { name: 'Prompt' }), 'animate svg icon');
  await user.click(screen.getByRole('button', { name: 'Score prompt' }));

  expect(backAfterReturn).toBeNull();
  expect(lookup).toHaveBeenCalledWith({ workspaceId: 'workspace', query: 'animate svg icon' });
  expect(screen.getByText('motion-router')).toBeTruthy();
  expect(screen.getByText('38 ms')).toBeTruthy();
});
