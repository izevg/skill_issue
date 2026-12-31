import { afterEach, expect, test, vi } from 'vitest';
import {
  BINARY_TTL_MS,
  createHostCache,
  HOST_LIST_TTL_MS,
  UNREACHABLE_TTL_MS,
} from '../../../../src/plugins/orca/plugin/src/remote/cache.ts';
import {
  environmentSelector,
  isHostDisconnected,
  parseOrcaHosts,
  resolveRemoteHost,
} from '../../../../src/plugins/orca/plugin/src/remote/router.ts';
import { parseRemoteHostMapping } from '../../../../src/plugins/orca/plugin/src/remote/ssh.ts';
import activate, { deactivate, launchObserver, runner } from '../../../../src/plugins/orca/plugin/src/worker.ts';
import { producerFixture } from '../../fixtures/capture.mjs';
import auditFixture from '../../fixtures/governance/report.json';

const fixture = await producerFixture();
const originalExec = runner.exec;

afterEach(() => {
  deactivate();
  runner.exec = originalExec;
  vi.unstubAllGlobals();
});

function ok(stdout) {
  return { code: 0, stdout: typeof stdout === 'string' ? stdout : JSON.stringify(stdout), stderr: '', failed: null };
}

const validateIssues = {
  schema_version: '1',
  issue_count: 1,
  issues: auditFixture.issues.skills.flatMap((row) => row.validation_issues),
};

function cliReply(commandText, sessions = []) {
  const routes = [
    ['--version', 'skill-issue 0.1.0'],
    ['status', { schema_version: '1', sessions }],
    ['doctor', fixture.cli.ok],
    ['audit', auditFixture.governance],
    ['validate', validateIssues],
    ['lookup', {
      schema_version: '1', ranker: 'systemone', method: 'live',
      results: [{ scope_root_id: 'global', skill_id: 'motion-router', description: 'Motion', score_bps: 9100, tier: 'required' }],
    }],
    ['load', { schema_version: '1', scope_root_id: 'global', skill_id: 'pdf-extract', content: '# Remote skill preview' }],
    ['setup', { schema_version: '1', applied: false }],
  ];
  const hit = routes.find(([token]) => commandText.includes(token));
  return hit ? ok(hit[1]) : { code: 1, stdout: '', stderr: 'unexpected command', failed: null };
}

function remoteHostHarness({
  workspaces,
  focusId,
  settings = { binary: 'skill-issue', setup: 'suggest', wslDistro: '', remoteHosts: '' },
}) {
  const panels = new Map();
  const calls = [];
  const stored = { ...settings };
  const settled = Promise.withResolvers();
  const api = {
    settings: {
      get: async () => ({ ...stored }),
      set: async (key, value) => { stored[key] = value; },
    },
    host: {
      call: async (id, data) => {
        calls.push([id, data]);
        if (id === 'workspace.readContext') return { workspaceId: focusId, displayName: 'Remote' };
        if (id === 'workspace.list') return { workspaces };
        if (id === 'statusBar.update') { settled.resolve(); return undefined; }
        return undefined;
      },
    },
    panels: { handle: (id, cb) => panels.set(id, cb), post() {} },
    commands: { register() {} },
    events: { on() {} },
    hooks: { on() {} },
    log() { settled.resolve(); },
  };
  return { api, panels, calls, stored, settled: settled.promise };
}

test('parseOrcaHosts, isHostDisconnected, and environmentSelector normalize host records', () => {
  // Arrange
  const payload = JSON.stringify({
    hosts: [
      { kind: 'ssh', id: 'box-1', name: 'dev@box', connected: false, connectionStatus: 'disconnected' },
      { kind: 'environment', id: 'env-1', name: 'staging', selector: '--environment staging-env', connected: true },
      { kind: 'environment', id: 'env-2', name: '-unsafe', selector: '--environment -bad' },
    ],
  });

  // Act
  const hosts = parseOrcaHosts(payload);

  // Assert
  expect(hosts).toHaveLength(3);
  expect(isHostDisconnected(hosts[0])).toBe(true);
  expect(isHostDisconnected(hosts[1])).toBe(false);
  expect(environmentSelector(hosts[1])).toBe('staging-env');
  expect(environmentSelector(hosts[2])).toBe('env-2');
});

test('resolveRemoteHost reports disconnected hosts, applies explicit overrides, and resolves paired environments', async () => {
  // Arrange
  const exec = vi.fn(async () => ok({
    hosts: [
      { kind: 'ssh', id: 'down', name: 'down.box', connected: false, connectionStatus: 'disconnected' },
      { kind: 'ssh', id: 'up', name: 'up.box', connected: true },
      { kind: 'environment', id: 'env-up', name: 'up.box', connected: true },
      { kind: 'environment', id: 'env-unmapped', name: 'orphan', connected: true },
    ],
  }));
  const cache = createHostCache();
  const mapping = parseRemoteHostMapping('ssh:up=ops@override.box');

  // Act
  const down = await resolveRemoteHost(exec, cache, mapping, 'ssh:down');
  const up = await resolveRemoteHost(exec, cache, mapping, 'ssh:up');
  const envUp = await resolveRemoteHost(exec, cache, parseRemoteHostMapping(''), 'env-up');
  const envOrphan = await resolveRemoteHost(exec, cache, parseRemoteHostMapping(''), 'env-unmapped');

  // Assert
  expect(exec).toHaveBeenCalledTimes(1);
  expect(down).toMatchObject({ kind: 'disconnected', reason: expect.stringContaining('disconnected') });
  expect(up).toEqual({ kind: 'ssh', target: 'ops@override.box', hostKey: 'ssh:up', hostLabel: 'SSH: ops@override.box' });
  expect(envUp).toMatchObject({ kind: 'environment', target: 'up.box', hostLabel: 'Remote: up.box' });
  expect(envOrphan).toMatchObject({ kind: 'disconnected', reason: expect.stringContaining('Map orphan=user@host') });
});

test('HostCache enforces TTL expiry, clears unreachable state, and deduplicates in-flight loads', async () => {
  // Arrange
  let clock = 1_000;
  const cache = createHostCache(() => clock);
  const hostGate = Promise.withResolvers();
  const loadHosts = vi.fn(() => hostGate.promise);
  const probeGate = Promise.withResolvers();
  const loadProbe = vi.fn(() => probeGate.promise);

  // Act
  const h1 = cache.dedupeHosts(loadHosts);
  const h2 = cache.dedupeHosts(loadHosts);
  hostGate.resolve({ ok: true, hosts: [] });
  await Promise.all([h1, h2]);

  const p1 = cache.dedupeProbe('ssh:a', 'box', 'skill-issue', loadProbe);
  const p2 = cache.dedupeProbe('ssh:a', 'box', 'skill-issue', loadProbe);
  probeGate.resolve('skill-issue');
  await Promise.all([p1, p2]);

  cache.setHosts({ ok: true, hosts: [] });
  cache.setBinary('ssh:a', 'box', 'skill-issue', '/usr/local/bin/skill-issue');
  cache.setUnreachable('ssh:b', 'down', 'offline');
  const beforeExpiry = [
    cache.getHosts() !== undefined,
    cache.getBinary('ssh:a', 'box', 'skill-issue'),
    cache.getUnreachable('ssh:b', 'down'),
  ];
  clock += UNREACHABLE_TTL_MS + 1;
  const afterUnreachable = cache.getUnreachable('ssh:b', 'down');
  clock += HOST_LIST_TTL_MS;
  const afterHosts = cache.getHosts();
  clock += BINARY_TTL_MS;
  const afterBinary = cache.getBinary('ssh:a', 'box', 'skill-issue');

  // Assert
  expect(loadHosts).toHaveBeenCalledTimes(1);
  expect(loadProbe).toHaveBeenCalledTimes(1);
  expect(beforeExpiry).toEqual([true, '/usr/local/bin/skill-issue', 'offline']);
  expect([afterUnreachable, afterHosts, afterBinary]).toEqual([null, undefined, null]);
});

test('Remote SSH worktree runs dashboard, session, lookup, doctor, setup, and preview over SSH without local SSE', async () => {
  // Arrange
  const fetchSpy = vi.fn(() => { throw new Error('local loopback fetch must not run for remote worktree'); });
  vi.stubGlobal('fetch', fetchSpy);
  const remotePath = '/srv/dev/repo';
  const sessionRow = {
    ...fixture.http.sessions.sessions[0],
    worktree_path: remotePath,
    static_baseline_est: 5000,
    net_tokens_saved_est: 4200,
    skills: fixture.http.detail.skills,
  };
  runner.exec = vi.fn(async (file, args) => {
    if (file === 'orca') return ok({ hosts: [{ kind: 'ssh', id: 'mybox', name: 'dev@mybox', connected: true }] });
    return cliReply(args.at(-1) ?? '', [sessionRow]);
  });

  const host = remoteHostHarness({
    focusId: 'wt-remote',
    workspaces: [{ id: 'wt-remote', kind: 'worktree', name: 'RemoteRepo', path: remotePath, hostId: 'ssh:mybox', projectId: 'p1' }],
    settings: { binary: 'skill-issue', setup: 'suggest', wslDistro: '', remoteHosts: 'ssh:mybox=dev@mybox' },
  });
  activate(host.api);
  await host.settled;

  // Act
  const dash = await host.panels.get('skill-issue.dashboard')({});
  const sessionKey = dash.sessions[0].key;
  const skills = await host.panels.get('skill-issue.session')({ workspaceId: 'wt-remote', key: sessionKey });
  const lookup = await host.panels.get('skill-issue.lookup')({ workspaceId: 'wt-remote', query: 'svg transitions' });
  const doctor = await host.panels.get('skill-issue.doctor')();
  const setup = await host.panels.get('skill-issue.setup')({ harness: 'codex' });
  const preview = await host.panels.get('skill-issue.control')({
    workspaceId: 'wt-remote', key: sessionKey, generation: dash.sessions[0].generation,
    root: 'global', skill: 'pdf-extract', action: 'preview', enabled: false,
  });
  const pinError = host.panels.get('skill-issue.control')({
    workspaceId: 'wt-remote', key: sessionKey, generation: dash.sessions[0].generation,
    root: 'global', skill: 'pdf-extract', action: 'pin', enabled: true,
  });
  const webUrlError = host.panels.get('skill-issue.web-url')();

  // Assert
  expect(fetchSpy).not.toHaveBeenCalled();
  expect(dash).toMatchObject({
    workspaceId: 'wt-remote', hostLabel: 'SSH: dev@mybox', remote: true, uiUrl: '',
    healthInfo: { modelPin: fixture.cli.ok.model_pin },
    tokenStats: { saved: 4200, baseline: 5000 },
  });
  expect(dash.governance.overlay.refreshRequired).toBe(true);
  expect(skills[0].id).toBe('pdf-extract');
  expect(lookup.hits[0].id).toBe('motion-router');
  expect(doctor).toContain('Scorer probe: ok');
  expect(setup).toContain('SSH: dev@mybox');
  expect(preview).toBe('# Remote skill preview');
  await expect(pinError).rejects.toThrow(/unavailable on remote worktrees/);
  await expect(webUrlError).rejects.toThrow(/only available for local worktrees/);
});

test('WSL paired worktree executes skill-issue through wsl.exe argv bridge and launchObserver stays local-only', async () => {
  // Arrange
  const wslPath = '/home/dev/wsl-repo';
  runner.exec = vi.fn(async (file, args) => {
    expect(file).toBe('wsl.exe');
    if (args.includes('worktree')) {
      return ok({ ok: true, worktrees: [{ id: 'wt-wsl', repoId: 'r1', name: 'WslRepo', path: wslPath }] });
    }
    return cliReply(args.join(' '));
  });
  const host = remoteHostHarness({
    focusId: 'wt-wsl',
    workspaces: [{ id: 'wt-local', kind: 'worktree', name: 'Local', path: '/local', hostId: 'local' }],
    settings: { binary: 'C:\\tools\\skill-issue.exe', setup: 'suggest', wslDistro: 'Ubuntu', remoteHosts: '' },
  });
  activate(host.api);
  await host.settled;

  // Act
  const dash = await host.panels.get('skill-issue.dashboard')({});
  const observe = launchObserver(host.api);
  await observe({ agent: 'codex', workspaceId: 'wt-wsl', workspaceKind: 'worktree' });

  // Assert
  expect(dash).toMatchObject({ workspaceId: 'wt-wsl', name: 'WslRepo', hostLabel: 'WSL: Ubuntu', remote: true });
  expect(host.calls.filter(([id]) => id === 'notifications.show')).toEqual([]);
});

test('Unmapped remote worktree surfaces actionable notice and configure clears cached diagnostics', async () => {
  // Arrange
  runner.exec = vi.fn(async (file, args) => {
    if (file === 'orca') return ok({ hosts: [{ kind: 'ssh', id: 'mybox', name: 'bad target name', connected: true }] });
    return cliReply(args.at(-1) ?? '');
  });
  const host = remoteHostHarness({
    focusId: 'wt-unmapped',
    workspaces: [{ id: 'wt-unmapped', kind: 'worktree', name: 'BoxRepo', path: '/srv/box', hostId: 'ssh:mybox' }],
  });
  activate(host.api);
  await host.settled;

  // Act
  const before = await host.panels.get('skill-issue.dashboard')({});
  await host.panels.get('skill-issue.configure')({
    binary: 'skill-issue', setup: 'suggest', wslDistro: '', remoteHosts: 'ssh:mybox=dev@mybox.internal',
  });
  const after = await host.panels.get('skill-issue.dashboard')({});

  // Assert
  expect(before.remote).toBe(true);
  expect(before.remoteNotice).toContain('Map ssh:mybox=user@host');
  expect(after.remote).toBe(true);
  expect(after.remoteNotice).toBeUndefined();
  expect(after.hostLabel).toBe('SSH: dev@mybox.internal');
});
