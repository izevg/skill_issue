import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { openLibrary, startEditor } from './webview.mjs';

const require = createRequire(import.meta.url);
const {
  buildWebviewHtml, createProxyHandler, readyConnection, resolveSessionSelection, validateProxyRequest,
} = require('../../src/plugins/vscode/extension/extension.js');

const guardCases = [
  ['GET', '/api/v1/health', true],
  ['POST', '/api/v1/sessions/s1/skills/global/sql-opt/pin', true],
  ['GET', '/bootstrap', false],
  ['POST', '/bootstrap', false],
  ['DELETE', '/api/v1/sessions/s1', false],
  ['PUT', '/api/v1/sessions/s1', false],
  ['GET', '/api//v1/health', false],
  ['GET', '/api/v1\\health', false],
  ['GET', '/api/./health', false],
  ['GET', '/api/../secret', false],
  ['GET', '/api/v1/%2e%2e/secret', false],
  ['GET', 'http://evil.example/api/v1/health', false],
  ['GET', '//127.0.0.1/api/v1/health', false],
  ['GET', '/api/v1/health?redirect=/bootstrap', false],
  ['GET', '/api/v1/health%3Ftoken%3Dfake', false],
  ['GET', '/api/v1/skills/global%2fother/sql-opt/preview', false],
  ['GET', '/api/v1/skills/global%5cother/sql-opt/preview', false],
  ['GET', '/api/v1/skills/global%23other/sql-opt/preview', false],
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

function listen(t, response = { schema_version: '1' }) {
  const requests = [];
  const server = createServer((req, res) => {
    req.setEncoding('utf8');
    let body = '';
    req.on('data', chunk => { body += chunk; });
    req.on('end', () => {
      requests.push({ method: req.method, path: req.url, headers: req.headers, body });
      res.end(JSON.stringify(response));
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

const invalidMessages = [
  ['a smuggled query', { method: 'GET', path: '/api/v1/health?path=/bootstrap' }],
  ['a GET with a body', { method: 'GET', path: '/api/v1/health', body: {} }],
];

invalidMessages.forEach(([name, message]) => {
  test(`proxy rejects ${name} before contacting the server`, async () => {
    // Arrange
    const calls = [];
    const proxy = createProxyHandler({ port: 3211, token: 'test' }, (...args) => calls.push(args));

    // Act
    const result = await proxy(message);

    // Assert
    assert.equal(result.status, 400);
    assert.deepEqual(calls, []);
  });
});

test('proxy reports an unavailable connection without attempting to send', async () => {
  // Arrange
  const calls = [];
  const proxy = createProxyHandler(null, (...args) => calls.push(args));

  // Act
  const result = await proxy({ method: 'GET', path: '/api/v1/health' });

  // Assert
  assert.deepEqual(result, { status: 503, error: 'skill-issue UI is unavailable.' });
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

const skillRoutes = [
  ['Load preview', 'GET', '/api/v1/skills/{root}/sql-opt/preview', '', 'scoped skill preview'],
  ['Pin', 'POST', '/api/v1/sessions/s2/skills/{root}/sql-opt/pin', '{"pinned":true,"expected_generation":7}', undefined],
  ['Mute', 'POST', '/api/v1/sessions/s2/skills/{root}/sql-opt/mute', '{"muted":true,"expected_generation":7}', undefined],
];
const roots = [`project:${'a'.repeat(64)}`, `extra:${'b'.repeat(64)}`];

roots.forEach(root => skillRoutes.forEach(([label, method, route, body, shown]) => {
  test(`editor routes ${label} for a skill in the ${root.split(':')[0]} scope through the authenticated proxy`, async t => {
    // Arrange
    const { requests, port } = await listen(t, { read_only: true, content: 'scoped skill preview' });
    const token = 'test-capability';
    const proxy = createProxyHandler({ port, token });
    const library = await openLibrary(buildWebviewHtml('nonce'), child, root, proxy);
    await library.pick(JSON.stringify(['codex', 'host', 'worker']));

    // Act
    const displayed = await library.press(label);
    const wire = requests.map(row => [row.method, row.path, row.body, row.headers.authorization]);

    // Assert
    assert.deepEqual(wire, [[method, route.replace('{root}', root), body, `Bearer ${token}`]]);
    assert.equal(displayed, shown);
  });
}));

test('editor refuses to display a preview without a read-only guarantee', async t => {
  // Arrange
  const { port } = await listen(t, { read_only: false, content: 'unverified content' });
  const proxy = createProxyHandler({ port, token: 'test-capability' });
  const library = await openLibrary(buildWebviewHtml('nonce'), child, roots[0], proxy);
  await library.pick(JSON.stringify(['codex', 'host', 'worker']));

  // Act
  const displayed = await library.press('Load preview');

  // Assert
  assert.equal(displayed, 'Read-only preview unavailable.');
});

const readyPid = 5421;
const readyUrl = 'http://127.0.0.1:4321';
const capability = 'test-capability-token-'.repeat(2);

async function readyLine(t, message = {}, file = {}) {
  const directory = await mkdtemp(join(tmpdir(), 'skill-issue-companion-'));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const tokenFile = join(directory, 'ui-session.json');
  await writeFile(tokenFile, JSON.stringify({ pid: readyPid, url: readyUrl, token: capability, ...file }), { mode: 0o600 });
  return JSON.stringify({ pid: readyPid, url: readyUrl, token_file: tokenFile, schema_version: '1', ...message });
}

test('editor accepts a readiness capability matching the spawned process and loopback URL', async t => {
  // Arrange
  const line = await readyLine(t);

  // Act
  const connection = await readyConnection(line, readyPid);

  // Assert
  assert.deepEqual(connection, { port: 4321, token: capability });
});

const rejectedConnections = [
  ['ready PID mismatch', { pid: 44 }, {}, /Invalid skill-issue UI ready message/],
  ['non-loopback ready URL', { url: 'http://192.0.2.1:4321' }, {}, /Invalid skill-issue UI ready message/],
  ['capability PID mismatch', {}, { pid: 44 }, /does not match this process/],
  ['capability URL mismatch', {}, { url: 'http://127.0.0.1:4322' }, /does not match this process/],
  ['missing bearer token', {}, { token: undefined }, /does not match this process/],
  ['malformed bearer token', {}, { token: 'short token' }, /does not match this process/],
];

rejectedConnections.forEach(([name, message, file, error]) => {
  test(`editor rejects readiness with ${name}`, async t => {
    // Arrange
    const line = await readyLine(t, message, file);

    // Act
    const result = readyConnection(line, readyPid);

    // Assert
    await assert.rejects(result, error);
  });
});

test('editor ignores non-object messages at the registered webview listener', async t => {
  // Arrange
  const { receive, posts } = startEditor(t);
  const invalid = [null, undefined, false, 42, 'api', []];

  // Act
  const replies = await Promise.all(invalid.map(value => receive(value)));

  // Assert
  assert.deepEqual(replies, Array(invalid.length).fill(undefined));
  assert.deepEqual(posts, []);
});

const cleanupActions = [
  ['workspace folder removal', host => host.removeFolder()],
  ['deactivation', host => host.plugin.deactivate()],
];

cleanupActions.forEach(([name, stop]) => {
  test(`editor terminates the UI child on ${name}`, { timeout: 4000 }, async t => {
    // Arrange
    const host = startEditor(t);
    const [{ child: process, binary, args }] = host.children;
    const exited = once(process, 'exit');

    // Act
    stop(host);
    const [, signal] = await exited;

    // Assert
    assert.deepEqual([binary, ...args], ['configured-skill-issue', 'ui', '--port', '0', '--json-ready']);
    assert.equal(signal, 'SIGTERM');
  });
});

test('editor terminates a child that announces invalid readiness', { timeout: 4000 }, async t => {
  // Arrange
  const host = startEditor(t, 'console.log("{}"); setInterval(() => {}, 1000)');

  // Act
  const [, signal] = await once(host.children[0].child, 'exit');

  // Assert
  assert.equal(signal, 'SIGTERM');
});
