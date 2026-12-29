import { execFile } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { HttpResponse, http } from 'msw';
import { setupServer } from 'msw/node';
import { afterAll, afterEach, beforeAll, expect, onTestFinished, test, vi } from 'vitest';
import { doctorReport, origin, parseSession, parseSkills, previewPath, skillPath } from '../../../src/plugins/orca/plugin/src/protocol.ts';
import { launchObserver } from '../../../src/plugins/orca/plugin/src/worker.ts';
import { producerFixture } from '../fixtures/capture.mjs';
import { orcaHost, startOrca } from '../support/orca.mjs';
import { write } from '../support/runtime.mjs';

vi.mock('node:child_process', async importOriginal => {
  const original = await importOriginal();
  return { ...original, execFile: vi.fn(original.execFile) };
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
beforeAll(() => server.listen({ onUnhandledFrame: 'error' }));
afterAll(() => server.close());
afterEach(() => { server.resetHandlers(); vi.unstubAllEnvs(); vi.useRealTimers(); });

async function attach(responses, binary) {
  const cache = await mkdtemp(join(tmpdir(), 'orca-companion-'));
  onTestFinished(() => rm(cache, { recursive: true, force: true }));
  vi.stubEnv('SKILL_ISSUE_CACHE_DIR', cache);
  await write(join(cache, 'ui-session.json'), JSON.stringify({ url: address, token }));
  const reads = [];
  const paths = { sessions: fixture.http.sessions, health: fixture.http.health, 'metrics/summary': fixture.http.metrics,
    [detail]: fixture.http.detail, [preview]: fixture.http.preview, ...responses };
  server.use(...Object.entries(paths).map(([path, data]) => http.get(address + '/api/v1/' + path, ({ request }) => {
    reads.push([path, request.headers.get('authorization')]);
    return HttpResponse.json(data);
  })));
  return { ...await startOrca(worktree, binary), reads };
}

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
      return HttpResponse.json({ schema_version: '1', bootstrap_url: handoffUrl, expires_at_ms: 999999 });
    }),
    http.post(`${address}/api/v1/skills/lookup`, async ({ request }) => {
      const body = await request.json();
      expect(body).toEqual({ query: 'svg animation', project_key: worktree, offline: false, limit: 8 });
      return HttpResponse.json({
        schema_version: '1', ranker: 'systemone', mode: 'live', latency_ms: 25,
        results: [{ scope_root_id: 'global', skill_id: 'motion-router', description: 'Motion',
          probability_bps: 9100, tier: 'required', ranker: 'systemone' }],
      });
    }),
  );

  const webUrl = await host.panels.get('skill-issue.web-url')();
  const result = await host.panels.get('skill-issue.lookup')({ query: 'svg animation' });

  expect(webUrl).toBe(handoffUrl);
  expect(result).toEqual({
    query: 'svg animation', ranker: 'systemone', mode: 'live', latencyMs: 25,
    hits: [{ root: 'global', id: 'motion-router', description: 'Motion',
      probability: 9100, tier: 'required', ranker: 'systemone' }],
  });
});
