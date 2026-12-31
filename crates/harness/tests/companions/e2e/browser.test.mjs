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

async function savingsBounds(page) {
  const bounds = [];
  for (const width of [320, 816]) {
    await page.setViewportSize({ width, height: 812 });
    const edges = await page.locator('.metric .ring-value').evaluate(value => {
      const range = document.createRange();
      range.selectNodeContents(value);
      const text = range.getBoundingClientRect();
      const card = value.closest('.metric').getBoundingClientRect();
      return { percent: value.textContent, fits: text.width > 0 && text.right < card.right };
    });
    bounds.push({ width, ...edges });
  }
  return bounds;
}

async function shortButtonSizes(page) {
  const sizes = [];
  for (const viewport of [320, 1440]) {
    await page.setViewportSize({ width: viewport, height: 812 });
    for (const name of ['All', 'Pin']) {
      const bounds = await page.getByRole('button', { name, exact: true }).evaluate(button => {
        const { width, height } = button.getBoundingClientRect();
        return { width, height };
      });
      sizes.push({ name, viewport, ...bounds });
    }
  }
  return sizes;
}

async function exerciseLibrary(page, session, connection) {
  await page.getByLabel('Session', { exact: true }).selectOption(session);
  await page.getByRole('heading', { name: 'Session activity' }).waitFor();
  const viewHeading = await page.locator('#view-title').evaluate(heading => heading.tagName);
  const detailHeadings = await page.locator('#details :is(h2, h3)').evaluateAll(headings =>
    headings.map(heading => heading.tagName));
  const activityRow = page.getByRole('row').filter({ hasText: skill });
  const routingReason = await activityRow.getByRole('cell', { name: 'required_match', exact: true }).textContent();
  await page.getByRole('button', { name: 'Library', exact: true }).click();
  const row = page.getByRole('row').filter({ hasText: skill });
  const buttonSizes = await shortButtonSizes(page);
  const path = 'sessions/' + session;
  const before = await api(connection, path);
  await row.getByRole('button', { name: 'Preview', exact: true }).click();
  const inspector = page.getByRole('region', { name: 'Skill inspection' });
  const heading = inspector.getByRole('heading', { name: skill });
  await heading.waitFor();
  const inspectionHeading = await heading.evaluate(node => node.tagName);
  const preview = await inspector.locator('pre').textContent();
  const afterPreview = await api(connection, path);
  await row.getByRole('button', { name: 'Pin', exact: true }).click();
  await row.getByRole('button', { name: 'Unpin', exact: true }).waitFor();
  await row.getByRole('button', { name: 'Mute', exact: true }).click();
  await row.getByRole('button', { name: 'Unmute', exact: true }).waitFor();
  const afterControls = await api(connection, path);
  return {
    before, preview, afterPreview, afterControls, routingReason, buttonSizes, viewHeading, detailHeadings, inspectionHeading,
  };
}

async function performDoctor(page) {
  await page.getByRole('button', { name: 'Overview', exact: true }).click();
  await page.getByRole('button', { name: 'Run Doctor', exact: true }).click();
  await page.getByText('Doctor completed', { exact: true }).waitFor();
  return page.getByText('fixture@1.0.0 · Reachable at last probe', { exact: true }).textContent();
}

async function exerciseResponsiveLibrary(page) {
  await page.setViewportSize({ width: 375, height: 812 });
  await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' });
  await page.getByRole('button', { name: 'Worktrees', exact: true }).click();
  await page.getByRole('button', { name: 'Inspect session' }).click();
  const overview = page.getByRole('button', { name: 'Overview', exact: true });
  const activeTab = await overview.getAttribute('aria-current');
  const selected = await page.getByLabel('Session', { exact: true }).inputValue();
  await page.getByRole('table', { name: 'Session skills' }).getByRole('progressbar').first().waitFor();

  await page.getByRole('button', { name: 'Library', exact: true }).click();
  const search = page.getByRole('searchbox', { name: 'Filter skills' });
  await search.fill('no-such-skill');
  await page.getByText('No matching skills', { exact: true }).waitFor();
  await search.fill(skill);
  await page.getByRole('button', { name: 'Issues', exact: true }).click();
  await page.getByText('No matching skills', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Pinned', exact: true }).click();
  const preview = page.getByRole('row').filter({ hasText: skill }).getByRole('button', { name: 'Preview', exact: true });
  await preview.click();
  const close = page.getByRole('region', { name: 'Skill inspection' }).getByRole('button', { name: 'Close', exact: true });
  await close.waitFor();
  const inspector = page.getByRole('region', { name: 'Skill inspection' });
  const duration = await inspector.evaluate(node => getComputedStyle(node).transitionDuration);
  await close.press('Escape');
  await inspector.waitFor({ state: 'hidden' });
  const restoredFocus = await preview.evaluate(button => button === document.activeElement);
  await page.getByRole('button', { name: 'Muted', exact: true }).click();
  await preview.waitFor();
  const fitsViewport = await page.evaluate(() => document.documentElement.scrollWidth === innerWidth);
  return { activeTab, selected, duration, restoredFocus, fitsViewport };
}

async function exerciseConfigAndTheme(page, url) {
  await page.getByRole('button', { name: 'Setup & Config', exact: true }).click();
  const snippet = page.getByRole('heading', { name: 't3.json' }).locator('../..').locator('pre');
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: url });
  await page.getByRole('button', { name: 'Copy t3.json', exact: true }).click();
  await page.getByText('Copied t3.json', { exact: true }).waitFor();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  const configText = await snippet.textContent();

  const theme = page.getByRole('button', { name: 'Dark theme' });
  const before = await theme.getAttribute('aria-pressed');
  await theme.click();
  const changed = await page.evaluate(() => getComputedStyle(document.documentElement).colorScheme);
  await page.getByRole('heading', { name: 'skill-issue', exact: true }).hover();
  const rest = await theme.evaluate(button => getComputedStyle(button).backgroundColor);
  await theme.hover();
  const hovered = await theme.evaluate(button => getComputedStyle(button).backgroundColor);
  await page.reload();
  await page.getByLabel('Bootstrap capability').waitFor();
  const persisted = await theme.getAttribute('aria-pressed');
  const reloaded = await page.evaluate(() => getComputedStyle(document.documentElement).colorScheme);
  return { copied, configText, before, changed, persisted, reloaded, rest, hovered };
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
  const savings = await savingsBounds(page);
  const library = await exerciseLibrary(page, session, { url, token });
  const result = await performDoctor(page);
  const responsive = await exerciseResponsiveLibrary(page);
  const config = await exerciseConfigAndTheme(page, url);
  const replay = await page.request.post(url + '/bootstrap', { headers: { Origin: url }, data: { capability } });
  const replayBody = await replay.json();

  expect(beforeConnect).toEqual({ visible: false, requests: [] });
  expect(unauthenticated.status()).toBe(401);
  expect(Object.hasOwn(denied, 'sessions')).toBe(false);
  expect(savings).toEqual([
    { width: 320, percent: '-130.0%', fits: true },
    { width: 816, percent: '-130.0%', fits: true },
  ]);
  expect(library.routingReason).toBe('required_match');
  expect(library.preview).toBe(skillSource);
  expect(library.viewHeading).toBe('H2');
  expect(new Set(library.detailHeadings)).toEqual(new Set(['H3']));
  expect(library.inspectionHeading).toBe('H3');
  expect(library.buttonSizes).toHaveLength(4);
  expect(library.buttonSizes.filter(({ width, height }) => !(width >= 44 && height >= 44))).toEqual([]);
  expect(sessionState(library.afterPreview)).toEqual(sessionState(library.before));
  expect(library.afterControls.skills[0]).toMatchObject({
    skill_id: skill, delivery_state: 'recommended', last_reason: 'required_match', pinned: true, muted: true,
  });
  expect(library.afterControls.counts.delivered).toBe(0);
  expect(result).toBe('fixture@1.0.0 · Reachable at last probe');
  expect(responsive).toEqual({
    activeTab: 'page', selected: session, duration: '0s', restoredFocus: true, fitsViewport: true,
  });
  expect(config).toMatchObject({ before: 'false', changed: 'dark', persisted: 'true', reloaded: 'dark' });
  expect(config.copied).toBe(config.configText);
  expect(config.hovered).not.toBe(config.rest);
  expect(replay.status()).toBe(401);
  expect(Object.hasOwn(replayBody, 'token')).toBe(false);
  expect(diagnostics).toEqual([]);
});
