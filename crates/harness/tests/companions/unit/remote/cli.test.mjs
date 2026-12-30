import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, expect, onTestFinished, test, vi } from 'vitest';
import { setupScopeFor } from '../../../../src/plugins/orca/plugin/src/remote/cli.ts';
import activate, { deactivate, runner } from '../../../../src/plugins/orca/plugin/src/worker.ts';
import { producerFixture } from '../../fixtures/capture.mjs';
import auditFixture from '../../fixtures/governance/report.json';
import { clockedNetwork, heldEventStream } from '../../support/orca.mjs';
import { write } from '../../support/runtime.mjs';

const fixture = await producerFixture();
const originalExec = runner.exec;
const address = 'http://127.0.0.1:45123';
const token = 'fixture-bearer'.repeat(3);

afterEach(() => {
  deactivate();
  runner.exec = originalExec;
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
});

function ok(stdout) {
  return { code: 0, stdout: typeof stdout === 'string' ? stdout : JSON.stringify(stdout), stderr: '', failed: null };
}

function workerHarness({ workspaces, initialFocusId, remoteHosts = 'ssh:mybox=dev@mybox' }) {
  const panels = new Map();
  const events = new Map();
  let focusId = initialFocusId;
  let statusCount = 0;
  let statusWaiter = Promise.withResolvers();
  const api = {
    settings: {
      get: async () => ({ binary: 'skill-issue', setup: 'suggest', wslDistro: '', remoteHosts }),
      set: async () => undefined,
    },
    host: {
      call: async (id) => {
        if (id === 'workspace.readContext') return { workspaceId: focusId, displayName: focusId };
        if (id === 'workspace.list') return { workspaces };
        if (id === 'statusBar.update') { statusCount += 1; statusWaiter.resolve(); return undefined; }
        return undefined;
      },
    },
    panels: { handle: (id, cb) => panels.set(id, cb), post() {} },
    commands: { register() {} },
    events: { on: (event, cb) => events.set(event, cb) },
    hooks: { on() {} },
    log() { statusWaiter.resolve(); },
  };
  return {
    api,
    panels,
    events,
    setFocus(next) { focusId = next; },
    async waitStatus() {
      const before = statusCount;
      if (before === 0) await statusWaiter.promise;
      statusWaiter = Promise.withResolvers();
    },
  };
}

test('Stale remote discovery resolving after local -> remote -> local never aborts the active local SSE feed', async () => {
  // Arrange
  const cache = await mkdtemp(join(tmpdir(), 'orca-r1-sse-'));
  onTestFinished(() => rm(cache, { recursive: true, force: true }));
  vi.stubEnv('SKILL_ISSUE_CACHE_DIR', cache);
  await write(join(cache, 'ui-session.json'), JSON.stringify({ url: address, token }));
  const requests = [];
  const stream = heldEventStream(': heartbeat\n\n');
  const paths = new Map([
    [address + '/api/v1/sessions', fixture.http.sessions],
    [address + '/api/v1/health', fixture.http.health],
    [address + '/api/v1/metrics/summary', fixture.http.metrics],
  ]);
  const network = clockedNetwork(paths, address + '/api/v1/events/stream', requests, [stream.response, stream.response]);
  vi.stubGlobal('fetch', network.fetch);

  const discoveryGate = Promise.withResolvers();
  runner.exec = vi.fn(async (file) => {
    if (file === 'orca') return discoveryGate.promise;
    return ok('skill-issue 0.1.0');
  });

  const host = workerHarness({
    initialFocusId: 'wt-local',
    workspaces: [
      { id: 'wt-local', kind: 'worktree', name: 'Local', path: '/fixture/workspace', hostId: 'local' },
      { id: 'wt-remote', kind: 'worktree', name: 'Remote', path: '/srv/remote', hostId: 'ssh:mybox' },
    ],
  });
  activate(host.api);
  await host.waitStatus();
  const changed = host.events.get('workspace.changed');

  // Act: switch local -> remote (held discovery) -> local, then release stale remote promise
  host.setFocus('wt-remote');
  const staleRemote = changed({ context: { workspaceId: 'wt-remote' } });
  await Promise.resolve();
  host.setFocus('wt-local');
  await changed({ context: { workspaceId: 'wt-local' } });
  discoveryGate.resolve(ok({ hosts: [{ kind: 'ssh', id: 'mybox', name: 'dev@mybox', connected: true }] }));
  await staleRemote;

  // Assert
  expect(requests.length).toBeGreaterThanOrEqual(1);
  expect(requests.at(-1).signal.aborted).toBe(false);
});

async function bootSshWorker(onRemoteCommand, workspaces = [
  { id: 'wt-remote', kind: 'worktree', name: 'Remote', path: '/srv/app', hostId: 'ssh:mybox' },
], initialFocusId = workspaces[0].id) {
  runner.exec = vi.fn(async (file, args) => {
    if (file === 'orca') return ok({ hosts: [{ kind: 'ssh', id: 'mybox', name: 'dev@mybox', connected: true }] });
    const cmd = args.at(-1) ?? '';
    const custom = onRemoteCommand(cmd);
    if (custom !== undefined) return custom;
    if (cmd.includes('--version')) return ok('skill-issue 0.1.0');
    if (cmd.includes('status')) return ok({ schema_version: '1', sessions: [] });
    if (cmd.includes('doctor')) return ok(fixture.cli.ok);
    return { code: 1, stdout: '', stderr: 'unexpected', failed: null };
  });
  const host = workerHarness({ initialFocusId, workspaces });
  activate(host.api);
  await host.waitStatus();
  return host;
}

test('Remote preview requires exact scope_root_id and skill_id match and rejects shadowed roots', async () => {
  // Arrange
  let loadPayload = { schema_version: '1', scope_root_id: 'global', skill_id: 'pdf-extract', content: '# Global content' };
  const host = await bootSshWorker((cmd) => (cmd.includes('load') ? ok(loadPayload) : undefined));
  const baseControl = {
    workspaceId: 'wt-remote', key: 'k', generation: 1, root: 'global', skill: 'pdf-extract', action: 'preview', enabled: false,
  };

  // Act & Assert
  const matched = await host.panels.get('skill-issue.control')(baseControl);
  expect(matched).toBe('# Global content');
  loadPayload = { schema_version: '1', scope_root_id: 'project:shadow123', skill_id: 'pdf-extract', content: '# Project secret' };
  await expect(host.panels.get('skill-issue.control')(baseControl)).rejects.toThrow(/shadowed or changed/);
  loadPayload = { schema_version: '1', scope_root_id: 'global', skill_id: 'other-skill', content: '# Wrong skill' };
  await expect(host.panels.get('skill-issue.control')(baseControl)).rejects.toThrow(/shadowed or changed/);
});

test('Remote governance maps skills validate warnings onto audit winners and refuses to mislabel on validate failure', async () => {
  // Arrange
  let failValidate = false;
  const host = await bootSshWorker((cmd) => {
    if (cmd.includes('audit')) return ok(auditFixture.governance);
    if (cmd.includes('validate')) {
      return failValidate
        ? { code: 1, stdout: '', stderr: 'validate failed', failed: null }
        : ok({ schema_version: '1', issue_count: 1, issues: auditFixture.issues.skills.flatMap((s) => s.validation_issues) });
    }
    return undefined;
  });

  // Act
  const withWarnings = await host.panels.get('skill-issue.dashboard')({});
  failValidate = true;
  const degraded = await host.panels.get('skill-issue.dashboard')({});

  // Assert
  const lintSkill = withWarnings.governance.skills.find((s) => s.id === 'lint-notes');
  expect(lintSkill.severity).toBe('Warnings');
  expect(degraded.governance).toBeNull();
  expect(degraded.governanceError).toContain('validation diagnostics');
});

test('Setup uses --scope user for user-only harnesses (hermes, kimi, openclaw) and --scope project for codex', async () => {
  // Arrange
  const setupCmds = [];
  const host = await bootSshWorker((cmd) => {
    if (!cmd.includes('setup')) return undefined;
    setupCmds.push(cmd);
    return ok({ schema_version: '1', applied: false });
  });

  // Act
  const hermesMsg = await host.panels.get('skill-issue.setup')({ harness: 'hermes' });
  const codexMsg = await host.panels.get('skill-issue.setup')({ harness: 'codex' });

  // Assert
  expect([setupScopeFor('hermes'), setupScopeFor('kimi'), setupScopeFor('openclaw'), setupScopeFor('codex')])
    .toEqual(['user', 'user', 'user', 'project']);
  expect(setupCmds[0]).toContain("'setup' 'hermes' '--scope' 'user' '--plan'");
  expect(setupCmds[1]).toContain("'setup' 'codex' '--scope' 'project' '--plan'");
  expect(hermesMsg).toContain('--scope user --plan');
  expect(codexMsg).toContain('--scope project --plan');
});

test('Failed remote sibling dashboard preserves focusedWorkspaceId and sibling worktree navigation', async () => {
  // Arrange
  const host = await bootSshWorker(
    (cmd) => (cmd.includes('/srv/sibling') ? { code: 1, stdout: '', stderr: 'sibling directory unavailable', failed: null } : undefined),
    [
      { id: 'wt-1', kind: 'worktree', name: 'Main', path: '/srv/main', hostId: 'ssh:mybox', projectId: 'proj-1' },
      { id: 'wt-2', kind: 'worktree', name: 'Sibling', path: '/srv/sibling', hostId: 'ssh:mybox', projectId: 'proj-1' },
    ],
    'wt-1',
  );

  // Act
  const siblingFailure = await host.panels.get('skill-issue.dashboard')({ workspaceId: 'wt-2' });

  // Assert
  expect(siblingFailure.workspaceId).toBe('wt-2');
  expect(siblingFailure.focusedWorkspaceId).toBe('wt-1');
  expect(siblingFailure.remote).toBe(true);
  expect(siblingFailure.remoteNotice).toContain('sibling directory unavailable');
  expect(siblingFailure.worktreeItems.map((item) => [item.id, item.focused])).toEqual([['wt-1', true], ['wt-2', false]]);
});

test('Pending lookup rejects without dispatching when focus switches to another SSH host', async () => {
  // Arrange
  const lookupCalls = [];
  let contextGate = null;
  runner.exec = vi.fn(async (file, args) => {
    if (file === 'orca') {
      return ok({
        hosts: [
          { kind: 'ssh', id: 'first', name: 'dev@first', connected: true },
          { kind: 'ssh', id: 'second', name: 'dev@second', connected: true },
        ],
      });
    }
    const cmd = args.at(-1) ?? '';
    if (cmd.includes('lookup')) lookupCalls.push(args);
    if (cmd.includes('--version')) return ok('skill-issue 0.1.0');
    if (cmd.includes('status')) return ok({ schema_version: '1', sessions: [] });
    if (cmd.includes('doctor')) return ok(fixture.cli.ok);
    return { code: 1, stdout: '', stderr: 'unexpected', failed: null };
  });
  const workspaces = [
    { id: 'one', kind: 'worktree', name: 'One', path: '/srv/one', hostId: 'ssh:first', projectId: 'p1' },
    { id: 'two', kind: 'worktree', name: 'Two', path: '/srv/two', hostId: 'ssh:second', projectId: 'p2' },
  ];
  const host = workerHarness({
    initialFocusId: 'one',
    workspaces,
    remoteHosts: 'ssh:first=dev@first,ssh:second=dev@second',
  });
  const baseCall = host.api.host.call;
  host.api.host.call = async (id, data) => {
    if (id === 'workspace.readContext' && contextGate !== null) await contextGate.promise;
    return baseCall(id, data);
  };
  activate(host.api);
  await host.waitStatus();

  // Act: start lookup for workspace 'one', hold readContext, switch focus to 'two' on ssh:second, then release
  contextGate = Promise.withResolvers();
  const pendingLookup = host.panels.get('skill-issue.lookup')({ workspaceId: 'one', query: 'sensitive prompt' });
  host.setFocus('two');
  contextGate.resolve();

  // Assert
  await expect(pendingLookup).rejects.toThrow(/focused worktree has changed/);
  expect(lookupCalls).toEqual([]);
});
