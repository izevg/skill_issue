import { access, mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { afterEach, expect, test, vi } from 'vitest';
import { editorHost } from '../support/editor.mjs';
import { startOrca } from '../support/orca.mjs';
import { api, binary, readReady, sandbox, start } from '../support/runtime.mjs';
import { seedSession } from '../support/session.mjs';
import { browserPage, cleanupStack } from './chromium.mjs';

afterEach(() => vi.unstubAllEnvs());

async function multiRoot(cleanup, page) {
  const fixture = await sandbox(cleanup);
  const second = join(fixture.home, 'second');
  await mkdir(second);
  await fixture.run(['index', 'refresh']);
  const firstSession = await seedSession(fixture, { host: 'first-session' });
  const secondSession = await seedSession(fixture, { cwd: second, host: 'second-session' });
  let html;
  const host = editorHost({
    folders: [fixture.project, second], binary: binary(), env: fixture.env, cleanup,
    render: source => { html = source; },
    publish: data => page.evaluate(message => window.postMessage(message, '*'), data),
  });
  await page.exposeFunction('editorPost', data => host.receive(data));
  await page.addInitScript(() => {
    window.acquireVsCodeApi = () => ({ postMessage: data => window.editorPost(data) });
  });
  const webview = 'http://vscode-webview.invalid/';
  await page.route(webview, route => route.fulfill({ contentType: 'text/html', body: html }));
  return { host, firstSession, secondSession, fixture, second, load: () => page.goto(webview) };
}

async function workspaceOptions(page, label) {
  await page.getByRole('option', { name: label, exact: true }).waitFor({ state: 'attached' });
  return page.getByRole('combobox', { name: 'Session' }).getByRole('option').allTextContents();
}

test('VS Code switches two real workspace children in Chromium and shuts down only the removed folder', async () => {
  const cleanup = cleanupStack();
  const { page, diagnostics } = await browserPage(cleanup);
  const { host, firstSession, secondSession, fixture, second, load } = await multiRoot(cleanup, page);
  const picker = page.getByRole('combobox', { name: 'Session' });

  await load();
  const first = await workspaceOptions(page, 'codex / first-session');
  const firstReady = await readReady((await host.children[0].output)[0]);
  host.focus(second);
  await load();
  const other = await workspaceOptions(page, 'codex / second-session');
  const secondReady = await readReady((await host.children[1].output)[0]);
  await picker.selectOption('["codex","second-session",null]');
  await page.getByRole('button', { name: 'Library', exact: true }).click();
  await page.getByRole('button', { name: 'Pin', exact: true }).click();
  await page.getByRole('button', { name: 'Unpin', exact: true }).waitFor();
  const controlPath = 'sessions/' + secondSession + '/skills/global/pdf-extract/mute';
  await api(secondReady, controlPath, { muted: true, expected_generation: 1 });
  await page.getByRole('button', { name: 'Unmute', exact: true }).waitFor();
  await page.getByRole('button', { name: 'Setup & Config', exact: true }).click();
  await page.getByRole('button', { name: 'Run Doctor', exact: true }).click();
  await page.getByRole('status').getByText('Doctor probe: ok (noul).', { exact: true }).waitFor();
  host.remove(fixture.project);
  const closed = await host.children[0].closed;
  const live = await api(secondReady, 'sessions/' + secondSession);
  const inactive = await api(secondReady, 'sessions/' + firstSession);
  const removed = access(firstReady.token_file);

  expect(first).toEqual(['Select a session', 'codex / first-session']);
  expect(other).toEqual(['Select a session', 'codex / second-session']);
  expect(firstReady.pid).not.toBe(secondReady.pid);
  expect(firstReady.url).not.toBe(secondReady.url);
  expect(firstReady.token_file).not.toBe(secondReady.token_file);
  expect(firstReady.token_file.startsWith(fixture.cacheDir + '/ui-sessions/')).toBe(true);
  expect(secondReady.token_file.startsWith(fixture.cacheDir + '/ui-sessions/')).toBe(true);
  expect(closed).toEqual([0, null]);
  await expect(removed).rejects.toMatchObject({ code: 'ENOENT' });
  expect(live.pinned_skills).toEqual([['global', 'pdf-extract']]);
  expect(live.muted_skills).toEqual([['global', 'pdf-extract']]);
  expect(inactive.pinned_skills).toEqual([]);
  expect(diagnostics).toEqual([]);
});

test.each(['override', 'xdg'])('Orca attaches to the real UI with %s cache discovery', async cache => {
  const cleanup = cleanupStack();
  const fixture = await sandbox(cleanup, { cache });
  await fixture.run(['index', 'refresh']);
  const session = await seedSession(fixture, {});
  const starting = start(fixture, cleanup, ['ui', '--port', '0'], 3);
  await starting.output;
  vi.stubEnv('SKILL_ISSUE_CACHE_DIR', fixture.env.SKILL_ISSUE_CACHE_DIR);
  vi.stubEnv('XDG_CACHE_HOME', fixture.env.XDG_CACHE_HOME);
  const host = await startOrca(fixture.project, binary());

  const dashboard = await host.panels.get('skill-issue.dashboard')();

  expect(dashboard.sessions.map(row => row.pk)).toEqual([session]);
  expect(dashboard.uiUrl).toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);
  expect(dashboard.healthInfo.indexedSkills).toBeGreaterThan(0);
  expect(host.logs).toEqual([]);
});

test.each([
  [{}, 'ok · noul'],
  [{ enabled: false }, 'skipped · scorer_disabled'],
  [{ status: 404 }, 'degraded · noul_unsupported'],
])('Orca Worker decodes real CLI Doctor output with scorer settings %j', async (options, probe) => {
  const cleanup = cleanupStack();
  const fixture = await sandbox(cleanup, options);
  const launching = start(fixture, cleanup, ['ui', '--port', '0'], 3);
  await launching.output;
  Object.entries(fixture.env).forEach(([key, value]) => vi.stubEnv(key, value));
  const host = await startOrca(fixture.project, binary());

  const result = await host.panels.get('skill-issue.doctor')();

  expect(result).toContain('Scorer probe: ' + probe + '.');
  expect(result).toContain('closed circuit');
  expect(result).toContain('SQLite: healthy.');
  expect(result).toContain(fixture.home + '/.codex/skills');
  expect(host.logs).toEqual([]);
});
