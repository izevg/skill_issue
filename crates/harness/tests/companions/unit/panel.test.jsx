// @vitest-environment happy-dom

import { act, cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Profiler } from 'react';
import { afterEach, expect, test, vi } from 'vitest';
import Panel, { setup } from '../../../src/plugins/orca/plugin/src/panel.tsx';
import { healthInfo, parseSessions, parseSkills, tokenStats } from '../../../src/plugins/orca/plugin/src/protocol.ts';
import { parseGovernance } from '../../../src/plugins/orca/plugin/src/governance/report.ts';
import auditFixture from '../fixtures/governance/report.json';
import producer from '../fixtures/producer-v1.json';
import { Host, mountRequests } from './panel-host.jsx';

const { http: fixture } = producer;
const panelEvents = new Map();
vi.mock('orca', async importOriginal => {
  const host = await importOriginal();
  return { ...host, plugin: { ...host.plugin, on: (event, handler) => {
    panelEvents.set(event, handler);
    return { dispose: () => panelEvents.delete(event) };
  } } };
});
afterEach(cleanup);
afterEach(() => { panelEvents.clear(); vi.restoreAllMocks(); });

function sampleDashboard(sessions = [], patch = {}) {
  return {
    workspaceId: 'workspace', name: 'Fixture', sessions, worktrees: [],
    health: 'Scorer closed', metrics: 'unknown saved, unknown baseline, unknown recommendations, unknown loads',
    healthInfo: healthInfo(fixture.health), tokenStats: tokenStats({}), uiUrl: 'http://127.0.0.1:45123', ...patch,
  };
}

async function mountPanel(handlers, { ctx = { subscriptions: [] }, onRender = () => undefined } = {}) {
  mountRequests({
    'skill-issue.settings': () => ({ binary: 'skill-issue', setup: 'suggest' }),
    ...handlers,
  });
  render(<Profiler id="Orca panel" onRender={onRender}><Host Panel={Panel} /></Profiler>);
  await act(async () => setup(ctx));
  return userEvent.setup({ delay: null, skipHover: true });
}

const panelChange = focusChanged => panelEvents.get('skill-issue.changed')({ focusChanged });
const backgroundChange = () => panelChange(false);

function livePanel() {
  const [session] = parseSessions(fixture.sessions);
  const [skill] = parseSkills(fixture.detail);
  const snapshot = sampleDashboard([session]);
  const dashboard = vi.fn().mockResolvedValue(snapshot);
  const skills = vi.fn().mockResolvedValue([skill]);
  return {
    snapshot, session, skill, dashboard, skills,
    handlers: { 'skill-issue.dashboard': dashboard, 'skill-issue.session': skills },
  };
}

test('Orca panel renders live session counts and pins the explicitly selected child', async () => {
  const sessions = parseSessions(fixture.sessions);
  const child = sessions.findIndex(session => session.child === 'agent');
  const requests = [];
  const user = await mountPanel({
    'skill-issue.dashboard': () => ({ workspaceId: 'workspace', name: 'Fixture', sessions,
      worktrees: [], health: 'Scorer closed', metrics: 'Session metrics' }),
    'skill-issue.session': () => parseSkills(fixture.detail),
    'skill-issue.control': payload => { requests.push(payload); return 'Session skill updated.'; },
  });
  const picker = screen.getByLabelText('Session');
  const pin = { selector: 'button', exact: true };
  const before = screen.queryByText('Pin', pin);

  await user.selectOptions(picker, 'session-' + child);
  await user.click(await screen.findByText('Pin', pin));

  const expectedSaved = 'Saved ' + sessions[child].saved;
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

test('Orca clamps RelativeTime at render time when the wall clock moves backward after refresh', async () => {
  const initialTime = 1_750_000_060_000;
  const skewedTime = initialTime - 33_000;
  const now = vi.spyOn(Date, 'now').mockReturnValue(initialTime);
  const dashboard = vi.fn().mockResolvedValue(sampleDashboard());
  const user = await mountPanel({ 'skill-issue.dashboard': dashboard });

  now.mockReturnValue(skewedTime);
  await user.click(screen.getByRole('tab', { name: 'Worktrees' }));
  const renderedAt = Date.parse(screen.getByText(/Updated/).querySelector('time').dateTime);

  expect(dashboard).toHaveBeenCalledTimes(1);
  expect(renderedAt).toBeLessThanOrEqual(skewedTime);
});

test('Orca background refresh keeps the loaded timestamp and actions available', async () => {
  const { snapshot, dashboard, handlers } = livePanel();
  const pending = Promise.withResolvers();
  await mountPanel(handlers);
  dashboard.mockReturnValue(pending.promise);

  let completion;
  await act(async () => { completion = backgroundChange(); });
  const status = screen.queryByRole('status');
  const timestamp = screen.getByText(/Updated/).querySelector('time');
  const disabled = [
    screen.getByRole('button', { name: 'Refresh' }).disabled,
    screen.getByRole('combobox', { name: 'Session' }).disabled,
    screen.getByRole('button', { name: 'Preview' }).disabled,
    screen.getByRole('button', { name: 'Pin', exact: true }).disabled,
    screen.getByRole('button', { name: 'Mute', exact: true }).disabled,
  ];
  await act(async () => { pending.resolve(snapshot); await completion; });

  expect(status).toBeNull();
  expect(timestamp).toBe(screen.getByText(/Updated/).querySelector('time'));
  expect(disabled).toEqual([false, false, false, false, false]);
});

test('Orca recovers a missing dashboard silently on a background update', async () => {
  const dashboard = vi.fn().mockResolvedValue(null);
  const pending = Promise.withResolvers();
  await mountPanel({ 'skill-issue.dashboard': dashboard });
  dashboard.mockReturnValue(pending.promise);

  let completion;
  await act(async () => { completion = backgroundChange(); });
  const spinner = screen.queryByRole('status');
  const disabled = screen.getByRole('button', { name: 'Refresh' }).disabled;
  await act(async () => { pending.resolve(sampleDashboard()); await completion; });

  expect([spinner, disabled]).toEqual([null, false]);
  expect(screen.getByRole('heading', { name: 'Fixture' }).textContent).toBe('Fixture');
});

test('Orca resets the current view and shows loading controls on a focus change', async () => {
  const { dashboard, handlers } = livePanel();
  const pending = Promise.withResolvers();
  const user = await mountPanel(handlers);
  await user.click(screen.getByRole('tab', { name: 'Worktrees' }));
  dashboard.mockReturnValue(pending.promise);

  let completion;
  await act(async () => { completion = panelChange(true); });
  const loading = {
    spinner: screen.queryByRole('status')?.textContent,
    disabled: screen.getByRole('button', { name: 'Refresh' }).disabled,
    previousView: screen.queryByRole('tabpanel', { name: 'Worktrees' }),
  };
  await act(async () => {
    pending.resolve(sampleDashboard([], { workspaceId: 'other-workspace', name: 'Other worktree' }));
    await completion;
  });

  expect(loading).toEqual({ spinner: 'Refreshing status…', disabled: true, previousView: null });
  expect(screen.getByRole('tabpanel', { name: 'Sessions' }).getAttribute('aria-label')).toBe('Sessions');
});

test('Orca skips rendering equivalent background payloads with reordered keys', async () => {
  const { snapshot, skill, dashboard, skills, handlers } = livePanel();
  const onRender = vi.fn();
  await mountPanel(handlers, { onRender });
  const reordered = value => Object.fromEntries(Object.entries(value).reverse());
  dashboard.mockResolvedValue(reordered(snapshot));
  skills.mockResolvedValue([reordered(skill)]);
  onRender.mockClear();

  await act(backgroundChange);

  expect(onRender).toHaveBeenCalledTimes(0);
});

test('Orca displays updated counts and skills after background sync', async () => {
  const { session, skill, dashboard, skills, handlers } = livePanel();
  await mountPanel(handlers);
  dashboard.mockResolvedValue(sampleDashboard([{ ...session, counts: { ...session.counts, delivered: 8 } }]));
  skills.mockResolvedValue([{ ...skill, id: 'updated-skill' }]);

  await act(backgroundChange);

  expect(screen.getByText(/Delivered 8 · Recommended/).textContent).toContain('Delivered 8');
  expect(screen.getByText('updated-skill').textContent).toBe('updated-skill');
});

async function mountGovernance(governance = parseGovernance(auditFixture.governance, auditFixture.issues)) {
  const dashboard = vi.fn().mockResolvedValue(sampleDashboard([], { governance }));
  const user = await mountPanel({ 'skill-issue.dashboard': dashboard });
  await user.click(screen.getByRole('tab', { name: 'Health' }));
  return { dashboard, user, governance, health: screen.getByRole('tabpanel', { name: 'Health' }) };
}

test.each([
  ['Domain', 'data (2)', 'Replay verified'],
  ['Role', 'reviewer (2)', 'Replay verified'],
  ['Scope', 'global (3)', 'Replay verified'],
  ['Severity', 'Blockers (1)', 'Quarantined'],
])('Orca groups Health skills by %s', async (buttonLabel, group, badge) => {
  const report = parseGovernance(auditFixture.governance, auditFixture.issues);
  report.skills.find(skill => skill.id === 'pdf-extract').evidence = 'local_replay_verified';
  const { user, health } = await mountGovernance(report);
  const card = within(health).getByRole('region', { name: 'Governance' });

  await user.click(within(card).getByRole('button', { name: buttonLabel, exact: true }));
  const row = within(card).getByText(group, { selector: 'summary' }).parentElement;
  const labels = row.textContent;

  expect(labels).toContain(badge);
});

test('Orca retains the Health audit while a silent refresh loads its replacement', async () => {
  const { dashboard, governance, health } = await mountGovernance();
  const pending = Promise.withResolvers();
  const replacement = { ...governance, overlay: { ...governance.overlay, refreshRequired: false } };
  dashboard.mockReturnValue(pending.promise);
  const card = within(health);

  let completion;
  await act(async () => { completion = backgroundChange(); });
  const during = {
    warning: card.getByRole('alert').textContent.trim(),
    loading: screen.queryByRole('status'),
  };
  await act(async () => {
    pending.resolve(sampleDashboard([], { governance: replacement }));
    await completion;
  });
  const after = card.queryByRole('alert');

  expect(during).toEqual({ warning: 'Refresh required', loading: null });
  expect(after).toBeNull();
});

test('Orca Health renders the scoped collision and quarantine details', async () => {
  const { user, health } = await mountGovernance();
  const card = within(health);
  const collision = card.getByText('Collisions (1)', { selector: 'summary' });
  const quarantine = card.getByText('Quarantined overlays (1)', { selector: 'summary' });

  await user.click(collision);
  await user.click(quarantine);
  const collisionDetail = collision.parentElement.textContent;
  const quarantineDetail = quarantine.parentElement.textContent;

  expect(collisionDetail).toContain('Alternative');
  expect(collisionDetail).toContain('62.5%');
  expect(quarantineDetail).toContain('TEXT_DIGEST_MISMATCH');
});

test('Orca Health preserves index and scorer information without governance', async () => {
  const { health } = await mountGovernance(null);

  const content = within(health);
  const fallback = content.getByText('Governance is unavailable on this server.').textContent;
  const scorer = content.getByRole('heading', { name: 'Token Economics & Scorer' }).textContent;

  expect(fallback).toBe('Governance is unavailable on this server.');
  expect(scorer).toBe('Token Economics & Scorer');
});

test('Orca keeps the last loaded snapshot visible when a background request fails', async () => {
  const { session, skill, dashboard, skills, handlers } = livePanel();
  await mountPanel(handlers);
  dashboard.mockResolvedValue(sampleDashboard([{ ...session, counts: { ...session.counts, delivered: 8 } }]));
  skills.mockRejectedValue(new Error('Session unavailable'));
  const previousCounts = screen.getByText(/Delivered 0 · Recommended/);
  const previousSkill = screen.getByText(skill.id);

  await act(backgroundChange);

  expect(screen.getByText(/Delivered 0 · Recommended/)).toBe(previousCounts);
  expect(screen.getByText(skill.id)).toBe(previousSkill);
  expect(screen.queryByRole('alert')).toBeNull();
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
  const stats = ['Indexed skills', 'Circuit', 'Scorer tokens', 'fixture@1.0.0']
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
  expect(stats).toEqual(['Indexed skills', 'Circuit', 'Scorer tokens', 'fixture@1.0.0']);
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
  await user.click(screen.getByRole('textbox', { name: 'Prompt' }));
  await user.paste('animate svg icon');
  await user.click(screen.getByRole('button', { name: 'Score prompt' }));

  expect(backAfterReturn).toBeNull();
  expect(lookup).toHaveBeenCalledWith({ workspaceId: 'workspace', query: 'animate svg icon' });
  expect(screen.getByText('motion-router')).toBeTruthy();
  expect(screen.getByText('38 ms')).toBeTruthy();
});

test('Orca panel renders remote host badge, disables Web UI, and validates WSL/SSH settings inline', async () => {
  const configure = vi.fn(input => input);
  const user = await mountPanel({
    'skill-issue.dashboard': () => sampleDashboard([], {
      uiUrl: '', hostLabel: 'WSL: Ubuntu', remote: true,
      remoteNotice: 'Map ssh:mybox=dev@mybox.internal in Remote hosts settings.',
    }),
    'skill-issue.settings': () => ({ binary: 'skill-issue', setup: 'suggest', wslDistro: '', remoteHosts: '' }),
    'skill-issue.configure': configure,
  });
  const headerState = [screen.getByText('WSL: Ubuntu').textContent, screen.getByRole('button', { name: 'Web UI' }).disabled];
  const alertText = screen.getByRole('alert').textContent;
  await user.click(screen.getByRole('button', { name: 'Open Settings' }));
  const wslInput = screen.getByRole('textbox', { name: 'WSL distribution (paired server)' });
  const remoteInput = screen.getByRole('textbox', { name: 'Remote hosts (SSH mapping)' });
  await user.type(wslInput, 'local=Ubuntu');
  await user.type(remoteInput, 'ssh:box=-oProxyCommand=bad');
  await user.click(screen.getByRole('button', { name: 'Save settings' }));
  const invalidState = [configure.mock.calls.length, wslInput.getAttribute('aria-invalid'), remoteInput.getAttribute('aria-invalid')];
  await user.clear(wslInput);
  await user.type(wslInput, 'Ubuntu-24.04');
  await user.clear(remoteInput);
  await user.type(remoteInput, 'ssh:box=dev@box.internal:2222');
  await user.click(screen.getByRole('button', { name: 'Save settings' }));

  expect([headerState, invalidState]).toEqual([['WSL: Ubuntu', true], [0, 'true', 'true']]);
  expect(alertText).toContain('Remote worktree unavailable');
  expect(configure).toHaveBeenCalledWith({
    binary: 'skill-issue', setup: 'suggest', wslDistro: 'Ubuntu-24.04', remoteHosts: 'ssh:box=dev@box.internal:2222',
  });
  expect(screen.getByText('Settings saved.')).toBeTruthy();
});
