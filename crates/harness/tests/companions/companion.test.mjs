import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire, stripTypeScriptTypes } from 'node:module';
import { setImmediate } from 'node:timers/promises';
import { test } from 'node:test';
import vm from 'node:vm';
import { openLibrary } from './webview.mjs';

const require = createRequire(import.meta.url);
const plugin = new URL('../../src/plugins/orca/plugin/', import.meta.url);
const {
  buildWebviewHtml, createProxyHandler, resolveSessionSelection, validateProxyRequest,
} = require('../../src/plugins/vscode/extension/extension.js');

const guardCases = [
  ['GET', '/api/v1/health', true],
  ['POST', '/api/v1/sessions/s1/skills/global/sql-opt/pin', true],
  ['GET', '/bootstrap', false],
  ['DELETE', '/api/v1/sessions/s1', false],
  ['GET', '/api/../secret', false],
  ['GET', '/api/v1/%2e%2e/secret', false],
  ['GET', 'http://evil.example/api/v1/health', false],
  ['GET', '//127.0.0.1/api/v1/health', false],
  ['GET', '/api/v1/health?redirect=/bootstrap', false],
  ['GET', '/api/v1/health%3Ftoken%3Dfake', false],
  ['GET', '/api/v1/health#fragment', false],
  ['POST', '/api/v1/health\n', false],
];

guardCases.forEach(([method, path, allowed]) => {
  test(`API boundary handles ${method} ${JSON.stringify(path)}`, () => {
    // Arrange
    const expected = allowed;

    // Act
    const valid = validateProxyRequest(method, path);

    // Assert
    assert.equal(valid, expected);
  });
});

test('webview uses a nonce-only script and blocks direct network access', () => {
  // Arrange
  const nonce = 'test-nonce_1';

  // Act
  const html = buildWebviewHtml(nonce);
  const policy = html.match(/http-equiv="Content-Security-Policy" content="([^"]+)"/)?.[1];
  const scripts = Array.from(html.matchAll(/<script[^>]*>/g), match => match[0]);

  // Assert
  assert.equal(policy, "default-src 'none'; connect-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-test-nonce_1'");
  assert.deepEqual(scripts, ['<script nonce="test-nonce_1">']);
  assert.doesNotMatch(html, /(?:https?:\/\/|<base\b|\b(?:src|href)\s*=)/i);
});

function listen(t) {
  const requests = [];
  const server = createServer((req, res) => {
    req.setEncoding('utf8');
    let body = '';
    req.on('data', chunk => { body += chunk; });
    req.on('end', () => {
      requests.push({ method: req.method, path: req.url, headers: req.headers, body });
      res.end('{"schema_version":"1"}');
    });
  });
  t.after(() => server.close());
  server.listen(0, '127.0.0.1');
  return once(server, 'listening').then(() => ({ requests, port: server.address().port }));
}

test('proxy sends authenticated generation-guarded mutations to loopback', async t => {
  // Arrange
  const { requests, port } = await listen(t);
  const token = 'in-memory-test-capability';
  const proxy = createProxyHandler({ port, token });
  const path = '/api/v1/sessions/s1/skills/global/sql-opt/pin';
  const body = { pinned: true, expected_generation: 7 };

  // Act
  const result = await proxy({ method: 'POST', path, body });
  const [wire] = requests;

  // Assert
  assert.deepEqual(result, { status: 200, data: { schema_version: '1' } });
  assert.deepEqual([wire.method, wire.path, JSON.parse(wire.body)], ['POST', path, body]);
  assert.equal(wire.headers.host, `127.0.0.1:${port}`);
  assert.equal(wire.headers.authorization, `Bearer ${token}`);
  assert.match(wire.headers['idempotency-key'], /^[0-9a-f-]{36}$/);
});

test('proxy rejects a smuggled query before contacting the server', async () => {
  // Arrange
  const calls = [];
  const proxy = createProxyHandler({ port: 3211, token: 'test' }, (...args) => calls.push(args));

  // Act
  const result = await proxy({ method: 'GET', path: '/api/v1/health?path=/bootstrap' });

  // Assert
  assert.equal(result.status, 400);
  assert.deepEqual(calls, []);
});

const parent = {
  harness_id: 'codex', host_session_id: 'host', child_id_opt: null,
  session_pk: 's1', worktree_path: '/worktree', context_generation: 7,
};
const child = { ...parent, child_id_opt: 'worker', session_pk: 's2' };

test('editor refuses to bind controls when no concrete session is selected', () => {
  // Arrange
  const sessions = [parent];

  // Act
  const selected = resolveSessionSelection(sessions, '');

  // Assert
  assert.equal(selected, null);
});

test('editor session binding distinguishes the parent from its child', () => {
  // Arrange
  const sessions = [parent, child];
  const key = JSON.stringify(['codex', 'host', 'worker']);

  // Act
  const selected = resolveSessionSelection(sessions, key);

  // Assert
  assert.equal(selected, child);
});

test('editor library disables skill controls until a session is selected', async () => {
  // Arrange
  const library = await openLibrary(buildWebviewHtml('nonce'), child);

  // Act
  const controls = library.buttons().map(button => [button.textContent, button.disabled]);

  // Assert
  assert.deepEqual(controls, [['Load preview', true], ['Pin', true], ['Mute', true]]);
});

test('editor pin dispatches the selected child session and generation', async () => {
  // Arrange
  const library = await openLibrary(buildWebviewHtml('nonce'), child);
  await library.pick(JSON.stringify(['codex', 'host', 'worker']));
  const pin = library.buttons().find(button => button.textContent === 'Pin');

  // Act
  pin.onclick();
  await setImmediate();
  const posts = library.requests.filter(request => request.method === 'POST');
  const targets = posts.map(({ path, body }) => [path, body.pinned, body.expected_generation]);

  // Assert
  assert.deepEqual(targets, [['/api/v1/sessions/s2/skills/global/sql-opt/pin', true, 7]]);
});

function source(file) {
  return new vm.SourceTextModule(stripTypeScriptTypes(readFileSync(new URL(file, plugin), 'utf8')));
}

async function orcaFixture() {
  const invocations = [];
  const childProcess = new vm.SyntheticModule(['execFile'], function bind() {
    this.setExport('execFile', (...args) => invocations.push(args));
  });
  const protocol = source('src/protocol.ts');
  const worker = source('src/worker.ts');
  const imports = new Map([['./protocol', protocol], ['node:child_process', childProcess]]);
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

function hostFixture(setup, hostId, list) {
  const logs = [];
  const notices = [];
  const hooks = new Map();
  const workspace = { id: 'w1', kind: 'worktree', name: 'Local', hostId, path: '/worktree' };
  const handlers = new Map([
    ['workspace.list', list ?? (async () => ({ workspaces: [workspace] }))],
    ['workspace.readContext', async () => null],
    ['notifications.show', async value => notices.push(value)],
    ['statusBar.update', async () => ({ ok: true })],
  ]);
  const api = {
    commands: { register() {} }, events: { on() {} }, panels: { handle() {}, post() {} },
    hooks: { on: (event, handler) => hooks.set(event, handler) },
    host: { call: (method, ...args) => handlers.get(method)(...args) },
    settings: { get: async () => ({ setup }) },
    log: value => logs.push(value),
  };
  return { api, notices, logs, hooks };
}

const launch = { agent: 'codex', workspaceId: 'w1', workspaceKind: 'worktree' };

test('Orca launch hook suggests once for a local worktree and never invokes setup', async () => {
  // Arrange
  const { worker, invocations } = await orcaFixture();
  const { api, notices, hooks } = hostFixture(undefined, 'local');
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
    const { api, notices } = hostFixture(mode, hostId);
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
  const { api, notices, logs } = hostFixture(undefined, 'local', async () => { throw new Error('host unavailable'); });
  const observe = worker.launchObserver(api);

  // Act
  const decision = await observe(launch);

  // Assert
  assert.equal(decision, undefined);
  assert.deepEqual(logs, ['agent.launch.before: host unavailable']);
  assert.deepEqual(notices, []);
  assert.deepEqual(invocations, []);
});

test('Orca bundles a plugin identity that can coexist with Hookah', () => {
  // Arrange
  const manifest = new URL('orca-plugin.json', plugin);

  // Act
  const { id } = JSON.parse(readFileSync(manifest, 'utf8'));

  // Assert
  assert.equal(id, 'skill-issue');
});
