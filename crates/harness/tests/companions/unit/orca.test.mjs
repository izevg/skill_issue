import { execFile } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { HttpResponse, http } from 'msw';
import { setupServer } from 'msw/node';
import { afterAll, afterEach, beforeAll, expect, onTestFinished, test, vi } from 'vitest';
import { doctorReport, origin, parseSession, parseSkills, previewPath, skillPath } from '../../../src/plugins/orca/plugin/src/protocol.ts';
import activate, { deactivate, launchObserver } from '../../../src/plugins/orca/plugin/src/worker.ts';
import { producerFixture } from '../fixtures/capture.mjs';
import { clockedNetwork, heldEventStream, orcaHost } from '../support/orca.mjs';
import { write } from '../support/runtime.mjs';

vi.mock('node:child_process', async importOriginal => {
  const original = await importOriginal();
  return { ...original, execFile: vi.fn(original.execFile) };
});

vi.mock('node:fs/promises', async importOriginal => {
  const original = await importOriginal();
  return { ...original, readFile: vi.fn(original.readFile) };
});

const fixture = await producerFixture();
const address = 'http://127.0.0.1:45123';
const token = 'fixture-bearer'.repeat(3);
const worktree = '/fixture/workspace';
const child = fixture.http.sessions.sessions.find(row => row.child_id_opt === 'agent');
const detail = 'sessions/' + child.session_pk;
const preview = 'skills/global/pdf-extract/preview';
const selection = {
  workspaceId: 'workspace', key: '["codex","browser-session","agent"]', generation: 1,
  root: 'global', skill: 'pdf-extract', action: 'preview', enabled: false,
};
const server = setupServer();
beforeAll(() => server.listen({ onUnhandledRequest: 'error' }));
afterAll(() => server.close());
afterEach(() => {
  deactivate();
  server.resetHandlers();
  vi.mocked(readFile).mockReset();
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
  vi.useRealTimers();
});

const streamPath = address + '/api/v1/events/stream';
const streamHeaders = { 'Content-Type': 'text/event-stream' };
const watermark = fixture.http.sessions.snapshot_event_seq;
const discovery = JSON.stringify({ url: address, token });
const changePost = ['skill-issue.changed', { focusChanged: false }];
const focusPost = ['skill-issue.changed', { focusChanged: true }];
const heartbeat = () => HttpResponse.text(': heartbeat\n\n', { headers: streamHeaders });
const resync = () => HttpResponse.text('event: resync_required\ndata: {"schema_version":"1"}\n\n', { headers: streamHeaders });
const unavailable = () => HttpResponse.text('Unavailable', { status: 503 });
const wait = milliseconds => vi.advanceTimersByTimeAsync(milliseconds);
const apiPaths = { sessions: fixture.http.sessions, health: fixture.http.health, 'metrics/summary': fixture.http.metrics,
  [detail]: fixture.http.detail, [preview]: fixture.http.preview };

async function attach(responses, binary, ...streams) {
  const cache = await mkdtemp(join(tmpdir(), 'orca-companion-'));
  onTestFinished(() => rm(cache, { recursive: true, force: true }));
  vi.stubEnv('SKILL_ISSUE_CACHE_DIR', cache);
  await write(join(cache, 'ui-session.json'), discovery);
  return attachHttp(responses, binary, streams);
}

async function attachHttp(responses, binary, streams) {
  const reads = [];
  const paths = Object.entries({ ...apiPaths, ...responses });
  server.use(...streams, http.get(streamPath, heartbeat), ...paths.map(([path, data]) => http.get(address + '/api/v1/' + path, ({ request }) => {
    reads.push([path, request.headers.get('authorization')]);
    return HttpResponse.json(data);
  })));
  return { ...await bootWorker(binary), reads };
}

async function bootWorker(binary) {
  const host = orcaHost(worktree, binary);
  const posts = [];
  host.api.panels.post = (...post) => { posts.push(post); };
  activate(host.api);
  await host.settled;
  return { ...host, posts };
}

async function withFakeClock(start) {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.mocked(readFile).mockResolvedValue(discovery);
  const host = await start();
  await wait(0);
  return host;
}

async function attachFeed(requests, ...replies) {
  const paths = new Map(Object.entries(apiPaths).map(([path, data]) => [address + '/api/v1/' + path, data]));
  const network = clockedNetwork(paths, streamPath, requests, replies);
  const host = await withFakeClock(() => { vi.stubGlobal('fetch', network.fetch); return bootWorker(); });
  return { ...host, reads: network.reads };
}

async function atRetryBoundary(requests, milliseconds) {
  await wait(milliseconds - 1);
  const before = requests.length;
  await wait(1);
  return [before, requests.length];
}

test('Orca ignores routine agent status events', async () => {
  const host = await attach();

  await host.events.get('agent.status.changed')?.({ status: 'running', workspaceId: 'workspace' });

  expect(host.posts).toEqual([]);
});

test('Orca posts only once for duplicate workspace context events', async () => {
  const host = await attach();
  const context = { workspaceId: 'workspace' };
  const changed = host.events.get('workspace.changed');

  await changed({ context });
  await changed({ context: { ...context, terminals: [] } });

  expect(host.posts).toEqual([focusPost]);
});

test('Orca reports a second distinct workspace as a focus change', async () => {
  const host = await attach();
  const changed = host.events.get('workspace.changed');
  await changed({ context: { workspaceId: 'workspace' } });

  await changed({ context: { workspaceId: 'other-workspace' } });

  expect(host.posts).toEqual([focusPost, focusPost]);
});

test('Orca leaves the panel alone on a heartbeat-only stream', async () => {
  const host = await attachFeed([], heartbeat);

  await wait(320);

  expect(host.posts).toEqual([]);
});

test('Orca coalesces authenticated event frames into one background update', async () => {
  const encoder = new TextEncoder();
  const requests = [];
  const stream = () => {
    const body = new ReadableStream({
      start(sink) {
        sink.enqueue(encoder.encode(': heartbeat\r\n\r\n' + 'id: ' + (watermark + 1) + '\r\nevent: session.'));
        sink.enqueue(encoder.encode('updated\r\ndata: {}\r\n\r\n' +
          'id: ' + (watermark + 2) + '\nevent: skill.updated\ndata: {}\n\n'));
        sink.close();
      },
    });
    return new HttpResponse(body, { headers: streamHeaders });
  };
  const host = await attachFeed(requests, stream);

  await wait(249);
  const early = host.posts.slice();
  await wait(1);

  expect(requests[0].headers.get('authorization')).toBe('Bearer ' + token);
  expect(early).toEqual([]);
  expect(host.posts).toEqual([changePost]);
});

test('Orca reconnects at the last streamed event ID', async () => {
  const requests = [];
  const events = () => HttpResponse.text(
    `id: ${watermark + 1}\nevent: session.updated\ndata: {}\n\nid: ${watermark + 2}\nevent: skill.updated\ndata: {}\n\n`,
    { headers: streamHeaders },
  );
  await attachFeed(requests, events, heartbeat);

  await wait(2000);

  expect(requests.map(request => request.headers.get('last-event-id'))).toEqual([String(watermark), String(watermark + 2)]);
});

test('Orca caps reconnect backoff across consecutive stream failures', async () => {
  const requests = [];
  await attachFeed(requests, unavailable, unavailable, unavailable, unavailable, heartbeat);

  const first = await atRetryBoundary(requests, 2000);
  const second = await atRetryBoundary(requests, 5000);
  const third = await atRetryBoundary(requests, 10_000);
  const fourth = await atRetryBoundary(requests, 10_000);

  expect([first, second, third, fourth]).toEqual([[1, 2], [2, 3], [3, 4], [4, 5]]);
});

test('Orca resets its retry delay when a healthy idle stream opens', async () => {
  const requests = [];
  const idle = heldEventStream(': heartbeat\n\n');
  await attachFeed(requests, unavailable, unavailable, idle.response, heartbeat);
  await wait(7000);
  idle.send();

  idle.close();
  await wait(0);
  const retry = await atRetryBoundary(requests, 2000);

  expect(retry).toEqual([3, 4]);
});

test('Orca revalidates on a heartbeat-only reconnect with an existing cursor', async () => {
  const requests = [];
  const idle = heldEventStream(': heartbeat\n\n');
  const host = await attachFeed(requests, unavailable, idle.response);

  await wait(2000);
  idle.send();
  await wait(250);

  expect(requests.map(request => request.headers.get('last-event-id'))).toEqual([String(watermark), String(watermark)]);
  expect(host.posts).toEqual([changePost]);
});

test('Orca reseeds a rejected cursor without increasing the next retry delay', async () => {
  const requests = [];
  const host = await attachFeed(requests, resync, unavailable, heartbeat);

  const reseed = await atRetryBoundary(requests, 2000);
  const retry = await atRetryBoundary(requests, 2000);
  const sessionReads = host.reads.filter(url => url.endsWith('/sessions'));
  await wait(250);

  expect([reseed, retry, sessionReads.length]).toEqual([[1, 2], [2, 3], 3]);
  expect(host.posts).toEqual([changePost]);
});

test('Orca notifies the panel after reseeding a cursor on a healthy stream', async () => {
  const host = await attachFeed([], resync, heartbeat);

  await wait(2000);
  await wait(250);

  expect(host.posts).toEqual([changePost]);
});

test('Orca rejects a non-event-stream response even if its body contains an event', async () => {
  const invalid = () => HttpResponse.text('id: 15\nevent: session.updated\ndata: {}\n\n');
  const host = await attachFeed([], invalid);

  await wait(250);

  expect(host.logs).toEqual(['skill-issue events: skill-issue event stream unavailable (HTTP 200).']);
  expect(host.posts).toEqual([]);
});

test('Orca refuses an HTTP redirect from the event stream endpoint', async () => {
  const redirected = [];
  const target = address + '/api/v1/redirected';
  const host = await withFakeClock(() => attachHttp({}, undefined, [
    http.get(streamPath, () => HttpResponse.redirect(target, 302)),
    http.get(target, ({ request }) => { redirected.push(request.url); return heartbeat(); }),
  ]));

  await wait(250);

  expect(redirected).toEqual([]);
  expect(host.logs).toEqual(['skill-issue events: fetch failed']);
});

test('Orca deactivation aborts an open stream and drops its pending panel update', async () => {
  const requests = [];
  const stream = heldEventStream('id: 15\nevent: session.updated\ndata: {}\n\n');
  const host = await attachFeed(requests, stream.response, heartbeat);
  stream.send();
  await wait(0);
  const queued = vi.getTimerCount();

  deactivate();
  await wait(10_000);

  expect(queued).toBe(1);
  expect(requests.map(request => request.signal.aborted)).toEqual([true]);
  expect(host.posts).toEqual([]);
});

test('Orca deactivation cancels a queued reconnect', async () => {
  const requests = [];
  const host = await attachFeed(requests, unavailable, heartbeat);
  const queued = vi.getTimerCount();

  deactivate();
  const remaining = vi.getTimerCount();
  await wait(10_000);

  expect([queued, remaining, requests.length]).toEqual([1, 0, 1]);
  expect(host.posts).toEqual([]);
});

test('Orca dashboard decodes the binary session summary and authenticates its requests', async () => {
  const hosts = fixture.http.sessions.sessions.map(row => ({ ...row, tokens_saved_est: -1 }));
  const host = await attach({ sessions: { ...fixture.http.sessions, sessions: hosts } });
  const dashboard = host.panels.get('skill-issue.dashboard');

  const result = await dashboard();

  expect(result.sessions.find(row => row.child === 'agent')).toMatchObject({
    standing: child.active_phase, counts: child.counts, saved: child.net_tokens_saved_est, lastEvent: child.last_event_at_ms,
  });
  expect(host.reads).toContainEqual(['sessions', 'Bearer ' + token]);
  expect(result.health).toContain('Scorer: closed circuit; pin: fixture@1.0.0.');
  expect(result.uiUrl).toBe(address);
  expect(result.healthInfo).toEqual({
    indexedSkills: 1, issueCount: 0, circuitBreaker: 'closed', modelPin: 'fixture@1.0.0', p50Ms: 1, p95Ms: 1,
  });
  expect(result.tokenStats).toEqual({
    saved: fixture.http.metrics.net_tokens_saved_est, baseline: fixture.http.metrics.static_baseline_est,
    recommendations: fixture.http.metrics.runtime_recommendations_est, loads: fixture.http.metrics.loaded_skills_est,
    scorer: fixture.http.metrics.scorer_tokens_est,
  });
});

test.each([
  ['ok', 'ok · noul'],
  ['skipped', 'skipped · scorer_disabled'],
  ['degraded', 'degraded · noul_unsupported'],
])('Orca formats captured Doctor %s with readiness', (name, probe) => {
  const envelope = fixture.cli[name];

  const result = doctorReport(envelope);

  expect(result).toContain('Scorer probe: ' + probe + '.');
  expect(result).toContain('Global skill root: available.');
  expect(result).toContain('/fixture/.codex/skills');
  expect(result).toContain(envelope.remediation_hints[0]);
});

test('Orca reports the code from a Doctor error envelope', () => {
  const envelope = { schema_version: '1', error: { code: 'internal_error' } };

  const report = () => doctorReport(envelope);

  expect(report).toThrow(new Error('Doctor reported internal_error.'));
});

test('Orca retries the default executable from the user bin directory when the GUI PATH misses it', async () => {
  const host = await attach();
  const invoke = vi.mocked(execFile)
    .mockImplementationOnce((_binary, _args, _options, done) =>
      done(Object.assign(new Error('Missing executable'), { code: 'ENOENT' }), ''))
    .mockImplementationOnce((_binary, _args, _options, done) => done(null, JSON.stringify(fixture.cli.ok)));
  onTestFinished(() => invoke.mockReset());

  const report = await host.panels.get('skill-issue.doctor')();

  expect(report).toContain('Scorer probe: ok · noul.');
  expect(invoke.mock.calls.map(([binary]) => binary)).toEqual([
    'skill-issue', join(homedir(), '.local', 'bin', 'skill-issue'),
  ]);
});

test('Orca preserves a missing custom executable and reports the launch failure', async () => {
  const binary = '/fixture/custom/skill-issue';
  const host = await attach({}, binary);
  const invoke = vi.mocked(execFile).mockImplementationOnce((_binary, _args, _options, done) =>
    done(Object.assign(new Error('Missing executable'), { code: 'ENOENT' }), ''));
  onTestFinished(() => invoke.mockReset());

  const report = host.panels.get('skill-issue.doctor')();

  await expect(report).rejects.toThrow('skill-issue doctor failed (ENOENT).');
  expect(invoke.mock.calls.map(([path]) => path)).toEqual([binary]);
});

test.each([
  [{ workspaceId: 'other' }, /focused worktree has changed/],
  [{ key: '["codex","other",null]' }, /Select a concrete session/],
  [{ generation: 0, action: 'pin' }, /session changed/],
])('Orca rejects an invalid control target %j before reading skill detail', async (change, error) => {
  const host = await attach();
  const control = host.panels.get('skill-issue.control');

  const result = control({ ...selection, ...change });

  await expect(result).rejects.toThrow(error);
  expect(host.reads.map(([path]) => path)).not.toContain(detail);
});

test.each([
  [fixture.http.preview, { content: fixture.http.preview.content }],
  [{ ...fixture.http.preview, read_only: false }, { error: 'The server did not return a read-only skill preview.' }],
])('Orca enforces the server preview guarantee (%j)', async (response, expected) => {
  const host = await attach({ [preview]: response });
  const control = host.panels.get('skill-issue.control');

  const result = await control(selection).then(content => ({ content }), error => ({ error: error.message }));

  expect(result).toEqual(expected);
  expect(host.reads.slice(-2)).toEqual([[detail, 'Bearer ' + token], [preview, 'Bearer ' + token]]);
});

test.each(['https://127.0.0.1:8123', 'http://localhost:8123', 'http://127.0.0.1:65536',
  'http://127.0.0.1:8123/', 'http://127.0.0.1:8123@remote.example'])('Orca rejects discovery origin %s', value => {
  const resolve = () => origin(value);

  expect(resolve).toThrow('Expected a local skill-issue UI address.');
});

test.each(['project:' + 'a'.repeat(64), 'extra:' + 'b'.repeat(64)])('Orca preserves scoped skill paths %s', root => {
  const session = parseSession(child);
  const [skill] = parseSkills({ skills: [{ ...fixture.http.detail.skills[0], scope_root_id: root }] });

  const paths = [skillPath(session, skill), previewPath(skill)];

  expect(paths).toEqual(['/api/v1/' + detail + '/skills/' + root + '/pdf-extract',
    '/api/v1/skills/' + root + '/pdf-extract/preview']);
});

test.each(['.', '..', 'x/y', 'x\\y', 'x%3Ay', 'x?y', 'x#y', 'x\ny'])('Orca rejects invalid scope %j', root => {
  const payload = { skills: [{ ...fixture.http.detail.skills[0], scope_root_id: root }] };

  const decode = () => parseSkills(payload);

  expect(decode).toThrow('Invalid skill-issue scope identifier.');
});

test.each([{ host_session_id: '' }, { session_pk: '..' }])('Orca rejects an incomplete or unsafe identity %j', change => {
  const row = { ...child, ...change };

  const decode = () => parseSession(row);

  expect(decode).toThrow(/Incomplete skill-issue session identity|Invalid skill-issue API identifier/);
});

test('Orca suggests hook setup once per local worktree and harness', async () => {
  const { api, calls } = orcaHost(worktree);
  const observe = launchObserver(api);
  const event = { agent: 'codex', workspaceId: 'workspace', workspaceKind: 'worktree' };

  await observe(event);
  await observe(event);

  expect(calls.filter(([id]) => id === 'notifications.show')).toEqual([['notifications.show', {
    title: 'Review skill-issue hook setup', body: 'In Local, review skill-issue setup codex --scope project --plan.',
  }]]);
});

test('Orca times out stalled setup suggestions and ignores late settings', async () => {
  vi.useFakeTimers();
  const { api, calls, logs } = orcaHost(worktree);
  const pending = Promise.withResolvers();
  api.settings.get = () => pending.promise;
  const observe = launchObserver(api);
  const event = { agent: 'codex', workspaceId: 'workspace', workspaceKind: 'worktree' };

  const decision = observe(event);
  await vi.advanceTimersByTimeAsync(1800);
  await decision;
  pending.resolve({ setup: 'suggest' });
  await pending.promise;

  expect(calls).toEqual([]);
  expect(logs).toEqual(['agent.launch.before: Hook setup suggestion timed out.']);
});

test('Orca worker mints a browser handoff URL and scores a live prompt via the UI API', async () => {
  const host = await attach();
  const handoffUrl = `${address}/#bootstrap=minted-token`;
  server.use(
    http.post(`${address}/api/v1/auth/browser-handoff`, ({ request }) => {
      expect(request.headers.get('authorization')).toBe('Bearer ' + token);
      return HttpResponse.json({ schema_version: '1', url: handoffUrl });
    }),
    http.post(`${address}/api/v1/skills/lookup`, async ({ request }) => {
      const body = await request.json();
      expect(body).toEqual({ query: 'svg animation', project_key: worktree, offline: false, limit: 8 });
      return HttpResponse.json({
        schema_version: '1', ranker: 'systemone', method: 'live', latency_ms: 25,
        results: [{ scope_root_id: 'global', skill_id: 'motion-router', description: 'Motion',
          score_bps: 9100, tier: 'required' }],
      });
    }),
  );

  const webUrl = await host.panels.get('skill-issue.web-url')();
  const result = await host.panels.get('skill-issue.lookup')({ query: 'svg animation' });

  expect(webUrl).toBe(handoffUrl);
  expect(result).toEqual({
    query: 'svg animation', ranker: 'systemone', mode: 'live', latencyMs: 25,
    hits: [{ root: 'global', id: 'motion-router', description: 'Motion',
      probability: 9100, tier: 'required', ranker: null }],
  });
});
