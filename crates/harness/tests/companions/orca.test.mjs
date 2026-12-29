import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { stripTypeScriptTypes } from 'node:module';
import { setImmediate } from 'node:timers/promises';
import { test } from 'node:test';
import vm from 'node:vm';

const plugin = new URL('../../src/plugins/orca/plugin/', import.meta.url);
const parent = {
  harness_id: 'codex', host_session_id: 'host', child_id_opt: null,
  session_pk: 's1', worktree_path: '/worktree', context_generation: 7,
};
const child = { ...parent, child_id_opt: 'worker', session_pk: 's2' };

function source(file) {
  return new vm.SourceTextModule(stripTypeScriptTypes(readFileSync(new URL(file, plugin), 'utf8')));
}

async function orcaFixture(url = 'http://127.0.0.1:4521') {
  const invocations = [];
  const childProcess = new vm.SyntheticModule(['execFile'], function bind() {
    this.setExport('execFile', (...args) => invocations.push(args));
  });
  const protocol = source('src/protocol.ts');
  const worker = source('src/worker.ts');
  const discovery = new vm.SyntheticModule(['readFile'], function bind() {
    this.setExport('readFile', async () => JSON.stringify({ url, token: 'orca-test-token'.repeat(3) }));
  });
  const imports = new Map([
    ['./protocol', protocol], ['node:child_process', childProcess], ['node:fs/promises', discovery],
  ]);
  await worker.link(async specifier => {
    const known = imports.get(specifier);
    if (known) return known;
    const builtin = await import(specifier);
    const names = Object.keys(builtin);
    return new vm.SyntheticModule(names, function bind() {
      names.forEach(name => this.setExport(name, builtin[name]));
    });
  });
  await worker.evaluate();
  return { protocol: protocol.namespace, worker: worker.namespace, invocations };
}

test('Orca decodes the reported tuple without substituting the worktree', async () => {
  // Arrange
  const { protocol } = await orcaFixture();

  // Act
  const identities = [parent, child].map(row => protocol.parseSession(row).key);

  // Assert
  assert.deepEqual(identities, ['["codex","host",null]', '["codex","host","worker"]']);
});

test('Orca rejects a row that supplies a worktree without a host session ID', async () => {
  // Arrange
  const { protocol } = await orcaFixture();
  const incomplete = { ...parent, host_session_id: undefined };

  // Act
  const parse = () => protocol.parseSession(incomplete);

  // Assert
  assert.throws(parse, /Incomplete skill-issue session identity/);
});

test('Orca rejects session targets a URL parser could normalize to another ID', async () => {
  // Arrange
  const { protocol } = await orcaFixture();
  const malformed = { ...parent, session_pk: 's1\n' };

  // Act
  const parse = () => protocol.parseSession(malformed);

  // Assert
  assert.throws(parse, /Invalid skill-issue API identifier/);
});

function hostFixture({ setup, hostId, list, context = null, getSettings } = {}) {
  const logs = [];
  const notices = [];
  const hooks = new Map();
  const panels = new Map();
  const calls = [];
  const status = Promise.withResolvers();
  const workspace = { id: 'w1', kind: 'worktree', name: 'Local', hostId, path: '/worktree' };
  const handlers = new Map([
    ['workspace.list', list ?? (async () => ({ workspaces: [workspace] }))],
    ['workspace.readContext', async () => context],
    ['notifications.show', async value => notices.push(value)],
    ['statusBar.update', async () => status.resolve()],
  ]);
  const api = {
    commands: { register() {} }, events: { on() {} },
    panels: { handle: (id, handler) => panels.set(id, handler), post() {} },
    hooks: { on: (event, handler) => hooks.set(event, handler) },
    host: { call(method, ...args) { calls.push([method, args[1]?.signal]); return handlers.get(method)(...args); } },
    settings: { get: getSettings ?? (async () => ({ setup })) },
    log: value => logs.push(value),
  };
  return { api, notices, logs, hooks, panels, calls, settled: status.promise };
}

const launch = { agent: 'codex', workspaceId: 'w1', workspaceKind: 'worktree' };

test('Orca launch hook suggests once for a local worktree and never invokes setup', async () => {
  // Arrange
  const { worker, invocations } = await orcaFixture();
  const { api, notices, hooks } = hostFixture({ hostId: 'local' });
  worker.default(api);
  const before = hooks.get('agent.launch.before');

  // Act
  const decision = before(launch);
  before(launch);
  await setImmediate();

  // Assert
  assert.equal(decision, undefined);
  assert.deepEqual(notices, [{
    title: 'Review skill-issue hook setup',
    body: 'In Local, review skill-issue setup codex --scope project --plan.',
  }]);
  assert.deepEqual(invocations, []);
});

const skippedLaunches = [[undefined, 'ssh:build'], [undefined, 'runtime:wsl'], ['off', 'local']];

skippedLaunches.forEach(([mode, hostId]) => {
  test(`Orca launch hook skips ${hostId} in ${mode ?? 'default'} mode`, async () => {
    // Arrange
    const { worker, invocations } = await orcaFixture();
    const { api, notices } = hostFixture({ setup: mode, hostId });
    const observe = worker.launchObserver(api);

    // Act
    const decision = await observe(launch);

    // Assert
    assert.equal(decision, undefined);
    assert.deepEqual(notices, []);
    assert.deepEqual(invocations, []);
  });
});

test('Orca launch observer reports host failure and lets the launch continue', async () => {
  // Arrange
  const { worker, invocations } = await orcaFixture();
  const { api, notices, logs } = hostFixture({ list: async () => { throw new Error('host unavailable'); } });
  const observe = worker.launchObserver(api);

  // Act
  const decision = await observe(launch);

  // Assert
  assert.equal(decision, undefined);
  assert.deepEqual(logs, ['agent.launch.before: host unavailable']);
  assert.deepEqual(notices, []);
  assert.deepEqual(invocations, []);
});

test('Orca times out pending settings and ignores their late resolution', { timeout: 2400 }, async () => {
  // Arrange
  const { worker } = await orcaFixture();
  const pending = Promise.withResolvers();
  const { api, calls, logs } = hostFixture({ getSettings: () => pending.promise });
  const observe = worker.launchObserver(api);

  // Act
  const decision = await observe(launch);
  pending.resolve({ setup: 'suggest' });
  await setImmediate();

  // Assert
  assert.equal(decision, undefined);
  assert.deepEqual(calls, []);
  assert.deepEqual(logs, ['agent.launch.before: Hook setup suggestion timed out.']);
});

test('Orca aborts a stalled host call within the observer budget', { timeout: 2400 }, async () => {
  // Arrange
  const { worker } = await orcaFixture();
  const pending = Promise.withResolvers();
  const { api, calls, notices } = hostFixture({ list: () => pending.promise });
  const observe = worker.launchObserver(api);

  // Act
  const start = performance.now();
  const decision = await observe(launch);
  const elapsed = performance.now() - start;
  pending.resolve({ workspaces: [{ id: 'w1', kind: 'worktree', hostId: 'local', name: 'Late' }] });
  await setImmediate();

  // Assert
  assert.equal(decision, undefined);
  assert.ok(elapsed <= 2000, `Observer took ${elapsed} ms`);
  assert.deepEqual(calls.map(([method, signal]) => [method, signal?.aborted]), [['workspace.list', true]]);
  assert.deepEqual(notices, []);
});

const unsafeOrigins = [
  'https://127.0.0.1:8123', 'http://localhost:8123', 'http://127.0.0.1:65536',
  'http://127.0.0.1:8123/', 'http://127.0.0.1:8123@remote.example',
];
unsafeOrigins.forEach(value => {
  test(`Orca rejects the companion origin ${value}`, async () => {
    // Arrange
    const { protocol } = await orcaFixture();

    // Act
    const resolveOrigin = () => protocol.origin(value);

    // Assert
    assert.throws(resolveOrigin, /Expected a local skill-issue UI address/);
  });
});

test('Orca accepts the exact IPv4 loopback origin', async () => {
  // Arrange
  const { protocol } = await orcaFixture();
  const address = 'http://127.0.0.1:65535';

  // Act
  const result = protocol.origin(address);

  // Assert
  assert.equal(result, address);
});

const scopedRoots = [`project:${'a'.repeat(64)}`, `extra:${'b'.repeat(64)}`];

scopedRoots.forEach(root => {
  test(`Orca preserves the ${root.split(':')[0]} scope in both API paths`, async () => {
    // Arrange
    const { protocol } = await orcaFixture();
    const session = protocol.parseSession(child);
    const row = { scope_root_id: root, skill_id: 'sql-opt', delivery_state: 'recommended' };

    // Act
    const [skill] = protocol.parseSkills({ skills: [row] });
    const paths = [protocol.skillPath(session, skill), protocol.previewPath(skill)];

    // Assert
    assert.deepEqual([skill.root, skill.id, skill.standing], [root, 'sql-opt', 'recommended']);
    assert.deepEqual(paths, [
      `/api/v1/sessions/s2/skills/${root}/sql-opt`, `/api/v1/skills/${root}/sql-opt/preview`,
    ]);
  });
});

const invalidScopes = ['.', '..', 'x/y', 'x\\y', 'x%3Ay', 'x?y', 'x#y', 'x y', 'x\ny'];

invalidScopes.forEach(root => {
  test(`Orca rejects the unsafe scope ${JSON.stringify(root)}`, async () => {
    // Arrange
    const { protocol } = await orcaFixture();
    const payload = { skills: [{ scope_root_id: root, skill_id: 'sql-opt' }] };

    // Act
    const parse = () => protocol.parseSkills(payload);

    // Assert
    assert.throws(parse, /Invalid skill-issue scope identifier/);
  });
});

test('Orca panel keeps multiple sessions unselected until a concrete choice', async () => {
  // Arrange
  const { protocol } = await orcaFixture();
  const sessions = [parent, child].map(protocol.parseSession);
  const data = { workspaceId: 'w1', sessions };
  const key = sessions[1].key;

  // Act
  const initial = protocol.preferredKey(sessions, '');
  const remembered = protocol.preferredKey(sessions, key);
  const stale = protocol.preferredKey(sessions, 'stale');
  const disabled = protocol.controlTarget(data, initial, false);

  // Assert
  assert.deepEqual([initial, remembered, stale], ['', key, '']);
  assert.equal(disabled, null);
});

test('Orca panel rejects ambiguous duplicate sessions before producing a control target', async () => {
  // Arrange
  const { protocol } = await orcaFixture();
  const sessions = [child, { ...child, session_pk: 's3' }].map(protocol.parseSession);
  const key = sessions[0].key;

  // Act
  const session = protocol.selectedSession(sessions, key);
  const target = protocol.controlTarget({ workspaceId: 'w1', sessions }, key, false);

  // Assert
  assert.equal(session, null);
  assert.equal(target, null);
});

test('Orca panel preselects a lone session with its generation and worktree', async () => {
  // Arrange
  const { protocol } = await orcaFixture();
  const sessions = [protocol.parseSession(child)];
  const data = { workspaceId: 'w1', sessions };

  // Act
  const key = protocol.preferredKey(sessions, '');
  const target = protocol.controlTarget(data, key, false);

  // Assert
  assert.deepEqual(target, { workspaceId: 'w1', key: '["codex","host","worker"]', generation: 7 });
});

const detail = '/api/v1/sessions/s2';
const preview = '/api/v1/skills/global/sql-opt/preview';
const input = {
  workspaceId: 'w1', key: '["codex","host","worker"]', generation: 7,
  root: 'global', skill: 'sql-opt', action: 'preview', enabled: false,
};

async function workerControl(t, previewResponse) {
  const requests = [];
  const routes = new Map([
    ['/api/v1/sessions', { sessions: [child] }],
    ['/api/v1/health', {}],
    ['/api/v1/metrics/summary', {}],
    [detail, { skills: [{ scope_root_id: 'global', skill_id: 'sql-opt' }] }],
    [preview, previewResponse],
  ]);
  const server = createServer((req, res) => {
    requests.push([req.method, req.url]);
    res.end(JSON.stringify({ schema_version: '1', ...routes.get(req.url) }));
  });
  t.after(() => server.close());
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const { worker } = await orcaFixture(`http://127.0.0.1:${server.address().port}`);
  const { api, panels, settled } = hostFixture({ context: { workspaceId: 'w1' }, hostId: 'local' });
  worker.default(api);
  await settled;
  requests.length = 0;
  return { requests, control: panels.get('skill-issue.control') };
}

const invalidControls = [
  [{ workspaceId: 'w2' }, /focused worktree has changed/],
  [{ key: '["codex","other",null]' }, /Select a concrete session/],
  [{ generation: 6, action: 'pin' }, /session changed/],
];

invalidControls.forEach(([change, error]) => {
  test(`Orca worker rejects a control with invalid ${Object.keys(change)[0]}`, async t => {
    // Arrange
    const { requests, control } = await workerControl(t, { read_only: true, content: 'preview' });

    // Act
    const result = control({ ...input, ...change });

    // Assert
    await assert.rejects(result, error);
    assert.deepEqual(requests, [['GET', '/api/v1/sessions']]);
  });
});

test('Orca worker rejects skill content missing the read-only guarantee', async t => {
  // Arrange
  const { requests, control } = await workerControl(t, { read_only: false, content: 'protected preview' });

  // Act
  const result = control(input);

  // Assert
  await assert.rejects(result, /did not return a read-only skill preview/);
  assert.deepEqual(requests.slice(1), [['GET', detail], ['GET', preview]]);
});
