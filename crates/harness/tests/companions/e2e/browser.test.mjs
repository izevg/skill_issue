import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { api, loopback, sandbox, skill, skillSource, start } from '../support/runtime.mjs';
import { seedSession } from '../support/session.mjs';
import { browserPage, cleanupStack } from './chromium.mjs';

async function installedAction(fixture, cleanup) {
  const listener = await loopback();
  await listener.close();
  const port = String(listener.port);
  await fixture.run(['ui', '--install-t3', '--port', port]);
  const installation = JSON.parse(await readFile(join(fixture.project, 't3.json'), 'utf8'));
  const action = installation.scripts.find(entry => entry.name === 'Skill Issue Dashboard');
  if (action.command !== 'skill-issue ui --port ' + port ||
      action.previewUrl !== 'http://127.0.0.1:' + port) throw new Error('Unexpected installed T3 preview action.');
  const child = start(fixture, cleanup, action.command.split(' ').slice(1), 3);
  const [url, , printed] = await child.output;
  const capability = printed.match(/^Bootstrap capability: ([\w-]+)$/)?.[1];
  if (url !== action.previewUrl || !capability) throw new Error('Missing browser handoff from installed T3 command.');
  return { action, capability, url };
}

async function exerciseLibrary(page, session, connection) {
  await page.getByLabel('Session', { exact: true }).selectOption(session);
  await page.getByRole('heading', { name: 'Session activity' }).waitFor();
  const activityRow = page.getByRole('row').filter({ hasText: skill });
  const routingReason = await activityRow.getByRole('cell', { name: 'required_match', exact: true }).textContent();
  await page.getByRole('button', { name: 'Library', exact: true }).click();
  const row = page.getByRole('row').filter({ hasText: skill });
  const path = 'sessions/' + session;
  const before = await api(connection, path);
  await row.getByRole('button', { name: 'Preview', exact: true }).click();
  await page.getByRole('region', { name: 'Skill inspection' }).getByRole('heading', { name: skill }).waitFor();
  const preview = await page.getByRole('region', { name: 'Skill inspection' }).locator('pre').textContent();
  const afterPreview = await api(connection, path);
  await row.getByRole('button', { name: 'Pin', exact: true }).click();
  await row.getByRole('button', { name: 'Unpin', exact: true }).waitFor();
  await row.getByRole('button', { name: 'Mute', exact: true }).click();
  await row.getByRole('button', { name: 'Unmute', exact: true }).waitFor();
  const afterControls = await api(connection, path);
  return { before, preview, afterPreview, afterControls, routingReason };
}

async function performDoctor(page) {
  await page.getByRole('button', { name: 'Overview', exact: true }).click();
  await page.getByRole('button', { name: 'Run Doctor', exact: true }).click();
  await page.getByText('Doctor completed', { exact: true }).waitFor();
  return page.getByText('fixture@1.0.0 · Reachable at last probe', { exact: true }).textContent();
}

function sessionState(value) {
  const { generated_at_ms: _, ...state } = value;
  return state;
}

function observeStateRequests(page) {
  const requests = [];
  page.on('request', req => {
    if (new URL(req.url()).pathname.startsWith('/api/')) requests.push(req.url());
  });
  return requests;
}

test('installed T3 preview hands off once and controls a real session from Chromium', async () => {
  const cleanup = cleanupStack();
  const { page, diagnostics } = await browserPage(cleanup);
  const fixture = await sandbox(cleanup);
  await fixture.run(['index', 'refresh']);
  const session = await seedSession(fixture, {});
  const { action, capability, url } = await installedAction(fixture, cleanup);
  const { token } = JSON.parse(await readFile(join(fixture.cacheDir, 'ui-session.json'), 'utf8'));
  const dashboard = page.locator('#dashboard');
  const stateRequests = observeStateRequests(page);

  await page.goto(action.previewUrl);
  const input = page.getByLabel('Bootstrap capability');
  await input.waitFor();
  const beforeConnect = { visible: await dashboard.isVisible(), requests: stateRequests.slice() };
  const unauthenticated = await page.request.get(url + '/api/v1/snapshot');
  const denied = await unauthenticated.json();
  await input.fill(capability);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await page.getByRole('option', { name: 'codex / browser-session' }).waitFor({ state: 'attached' });
  const library = await exerciseLibrary(page, session, { url, token });
  const result = await performDoctor(page);
  const replay = await page.request.post(url + '/bootstrap', { headers: { Origin: url }, data: { capability } });
  const replayBody = await replay.json();

  expect(beforeConnect).toEqual({ visible: false, requests: [] });
  expect(unauthenticated.status()).toBe(401);
  expect(Object.hasOwn(denied, 'sessions')).toBe(false);
  expect(library.routingReason).toBe('required_match');
  expect(library.preview).toBe(skillSource);
  expect(sessionState(library.afterPreview)).toEqual(sessionState(library.before));
  expect(library.afterControls.skills[0]).toMatchObject({
    skill_id: skill, delivery_state: 'recommended', last_reason: 'required_match', pinned: true, muted: true,
  });
  expect(library.afterControls.counts.delivered).toBe(0);
  expect(result).toBe('fixture@1.0.0 · Reachable at last probe');
  expect(replay.status()).toBe(401);
  expect(Object.hasOwn(replayBody, 'token')).toBe(false);
  expect(diagnostics).toEqual([]);
});
