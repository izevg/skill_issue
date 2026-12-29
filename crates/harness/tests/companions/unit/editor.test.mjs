import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { HttpResponse, http } from 'msw';
import { setupServer } from 'msw/node';
import { afterAll, afterEach, beforeAll, expect, onTestFinished, test } from 'vitest';
import { producerFixture } from '../fixtures/capture.mjs';
import { editorHost, loadEditor } from '../support/editor.mjs';
import { write } from '../support/runtime.mjs';

const fixture = (await producerFixture()).http;
const port = 45124;
const url = 'http://127.0.0.1:' + port;
const api = url + '/api/v1/';
const token = 'fixture-bearer'.repeat(3);
const server = setupServer();
const extension = loadEditor();
beforeAll(() => server.listen({ onUnhandledFrame: 'error' }));
afterAll(() => server.close());
afterEach(() => server.resetHandlers());

async function editor(publish) {
  const cleanup = [];
  const folder = await mkdtemp(join(tmpdir(), 'editor-companion-'));
  cleanup.push(() => rm(folder, { recursive: true, force: true }));
  onTestFinished(async () => {
    for (const dispose of cleanup.reverse()) await dispose();
  });
  const tokenFile = join(folder, 'discovery.json');
  const script = `const { pid } = process;
    require('node:fs').writeFileSync(${JSON.stringify(tokenFile)}, JSON.stringify({ pid, url: ${JSON.stringify(url)}, token: ${JSON.stringify(token)} }));
    console.log(JSON.stringify({ schema_version: '1', pid, url: ${JSON.stringify(url)}, token_file: ${JSON.stringify(tokenFile)} }));
    setInterval(() => {}, 1000);`;
  let child;
  const host = editorHost({
    folders: [folder], binary: process.execPath, cleanup: action => cleanup.push(action), publish,
    launch(binary, _args, options) {
      child = spawn(binary, ['-e', script], options);
      return child;
    },
  });
  await host.children[0].output;
  // Wait until the readiness handshake has authenticated a JSON request.
  server.use(http.get(api + 'health', () => HttpResponse.json(fixture.health)));
  await waitForConnection(host);
  host.posts.length = 0;
  return { ...host, exit() { child.kill(); return host.children[0].closed; } };
}

async function waitForConnection(host) {
  for (let attempt = 0; attempt < 30; attempt++) {
    await host.receive({ type: 'api', id: 1, method: 'GET', path: '/api/v1/health' });
    if (host.posts.at(-1)?.status === 200) return;
    await delay(10);
  }
  throw new Error('VS Code did not attach to the fixture UI.');
}

test.each([
  ['GET', '/api/v1/health', true], ['POST', '/api/v1/sessions/s/skills/project:abc/pdf-extract/pin', true],
  ['GET', '/bootstrap', false], ['DELETE', '/api/v1/health', false],
  ['GET', '/api//v1/health', false], ['GET', '/api/v1/../health', false], ['GET', '/api/v1/%2e%2e/health', false],
  ['GET', '/api/v1/health#fragment', false], ['GET', '/api/v1/health?token=fake', false],
  ['GET', 'http://remote.example/api/v1/health', false], ['GET', '/api/v1/health\n', false],
])('VS Code validates %s %j at the webview boundary', (method, path, allowed) => {
  const result = extension.validateProxyRequest(method, path);

  expect(result).toBe(allowed);
});

test('VS Code HTML blocks direct network access using its nonce', () => {
  const html = extension.buildWebviewHtml('fixture-nonce');
  const policy = html.match(/http-equiv="Content-Security-Policy" content="([^"]+)"/)?.[1];

  expect(policy).toBe("default-src 'none'; connect-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-fixture-nonce'");
});

test('VS Code resolves the child tuple from the producer sessions list', () => {
  const sessions = fixture.sessions.sessions;
  const expected = sessions.find(row => row.child_id_opt === 'agent');

  const selected = extension.resolveSessionSelection(sessions, '["codex","browser-session","agent"]');

  expect(selected).toEqual(expected);
});

test.each([
  [{ pid: 44 }, {}, 'Invalid skill-issue UI ready message.'],
  [{ url: 'http://192.0.2.1:45124' }, {}, 'Invalid skill-issue UI ready message.'],
  [{}, { pid: 44 }, 'skill-issue UI capability does not match this process.'],
  [{}, { url: 'http://127.0.0.1:4322' }, 'skill-issue UI capability does not match this process.'],
  [{}, { token: 'short token' }, 'skill-issue UI capability does not match this process.'],
])('VS Code rejects mismatched readiness metadata %j %j', async (ready, file, error) => {
  const directory = await mkdtemp(join(tmpdir(), 'companion-readiness-'));
  onTestFinished(() => rm(directory, { recursive: true, force: true }));
  const tokenFile = join(directory, 'ui-session.json');
  await write(tokenFile, JSON.stringify({ pid: 42, url, token, ...file }));
  const line = JSON.stringify({ pid: 42, url, schema_version: '1', token_file: tokenFile, ...ready });

  const promise = extension.readyConnection(line, 42);

  await expect(promise).rejects.toThrow(error);
});

test('VS Code rejects multiple matches for the same child tuple', () => {
  const row = fixture.sessions.sessions.find(session => session.child_id_opt === 'agent');
  const sessions = [row, { ...row, session_pk: 'second-session' }];

  const selected = extension.resolveSessionSelection(sessions, '["codex","browser-session","agent"]');

  expect(selected).toBeNull();
});

test('VS Code resumes after the snapshot watermark and after delivering the next event', async () => {
  const host = await editor();
  const cursors = [];
  const watermark = fixture.snapshot.snapshot_event_seq;
  const frames = new Map([
    [null, 'event: resync_required\ndata: {"latest_event_seq":999}\n\n'],
    [String(watermark), 'id: 77\r\nevent: skill_state_changed\r\ndata: {}\r\n\r\n'],
    ['77', ': heartbeat\n\n'],
  ]);
  server.use(
    http.get(api + 'snapshot', () => HttpResponse.json(fixture.snapshot)),
    http.get(api + 'skills', () => HttpResponse.json(fixture.library)),
    http.get(api + 'events/stream', ({ request }) => {
      const cursor = request.headers.get('last-event-id');
      cursors.push([cursor, request.headers.get('authorization'), request.headers.get('host')]);
      return HttpResponse.text(frames.get(cursor), { headers: { 'Content-Type': 'text/event-stream' } });
    }),
  );

  await host.receive({ type: 'ready' });
  await expect.poll(() => cursors.slice(0, 3), { timeout: 3000 }).toHaveLength(3);

  const headers = ['Bearer ' + token, '127.0.0.1:' + port];
  expect(cursors.slice(0, 3)).toEqual([[null, ...headers], [String(watermark), ...headers], ['77', ...headers]]);
  const updates = host.posts.filter(message => message.type === 'dashboard');
  expect(updates.slice(0, 2).map(update => update.snapshot_event_seq)).toEqual([watermark, watermark]);
  expect(updates[0].sessions).toEqual(fixture.snapshot.sessions);
});

test('VS Code cancels the event stream reconnect when its child exits', async () => {
  const dashboard = Promise.withResolvers();
  const observers = new Map([['dashboard', dashboard.resolve]]);
  const host = await editor(message => observers.get(message.type)?.());
  const cursors = [];
  server.use(
    http.get(api + 'events/stream', ({ request }) => {
      cursors.push(request.headers.get('last-event-id'));
      return HttpResponse.text('event: resync_required\ndata: {}\n\n', { headers: { 'Content-Type': 'text/event-stream' } });
    }),
    http.get(api + 'snapshot', () => HttpResponse.json(fixture.snapshot)),
    http.get(api + 'skills', () => HttpResponse.json(fixture.library)),
  );
  await host.receive({ type: 'ready' });
  await dashboard.promise;

  await host.exit();
  const cursorsAtExit = cursors.slice();
  await delay(600); // Allow the pending 500 ms reconnect to run if it was not cancelled.

  expect(cursors).toEqual(cursorsAtExit);
  expect(host.posts.at(-1)).toEqual({ type: 'feedError', error: 'skill-issue UI exited (signal).' });
});

function doctorHandlers(operation) {
  const queries = [];
  server.use(
    http.post(api + 'doctor/run', async ({ request }) => {
      queries.push([await request.json(), request.headers.get('idempotency-key')]);
      return HttpResponse.json(fixture.accepted, { status: 202 });
    }),
    http.get(api + 'operations/' + fixture.accepted.operation_id,
      () => HttpResponse.json({ ...fixture.operation, status: 'running' }), { once: true }),
    http.get(api + 'operations/' + fixture.accepted.operation_id, () => HttpResponse.json(operation)),
  );
  return queries;
}

test.each([
  [fixture.operation, 'info', 'Doctor probe: ok (noul).'],
  [{ ...fixture.operation, result: { ...fixture.operation.result, probe: { status: 'degraded', reason: 'transport' } } },
    'warning', 'Doctor probe: degraded (transport).'],
  [{ ...fixture.operation, status: 'failed', result: { error: { message: 'Probe failed' } } },
    'error', 'Probe failed'],
  [{ ...fixture.operation, status: 'needs_confirmation' }, 'warning', 'Doctor needs confirmation.'],
])('VS Code reports terminal Doctor state through the command', async (operation, level, text) => {
  const host = await editor();
  const queries = doctorHandlers(operation);

  await host.commands.get('skill-issue.doctor')();

  expect(host.notices).toEqual([[level, text]]);
  expect(queries).toEqual([[{ probe_scorer: true }, expect.stringMatching(/^[\da-f-]{36}$/)]]);
});
