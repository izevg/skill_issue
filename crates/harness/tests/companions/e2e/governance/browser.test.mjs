import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { authorSource, seedGovernance } from '../../fixtures/governance/seed.mjs';
import { api, readReady, sandbox, start, write } from '../../support/runtime.mjs';
import { seedSession } from '../../support/session.mjs';
import { browserPage, cleanupStack } from '../chromium.mjs';

async function connect({ seedSibling = false, width = 375, prepare = null } = {}) {
  const cleanup = cleanupStack();
  const fixture = await sandbox(cleanup);
  const seed = await seedGovernance(fixture);
  if (prepare) await prepare(fixture, seed);
  if (seedSibling) await seedSession(fixture, { cwd: seed.sibling });
  const ready = start(fixture, cleanup, ['ui', '--port', '0', '--json-ready']);
  const [line] = await ready.output;
  const connection = await readReady(line);
  const handoff = await api(connection, 'auth/browser-handoff', {});
  const browser = await browserPage(cleanup);
  const { page, diagnostics } = browser;
  const apiRequests = [];
  page.on('request', request => {
    const { pathname } = new URL(request.url());
    if (pathname.startsWith('/api/')) apiRequests.push(pathname);
  });
  page.on('response', response => {
    if (response.status() >= 500) diagnostics.push(['response', response.status(), response.url()]);
  });
  page.on('requestfailed', request => {
    const failure = request.failure()?.errorText;
    if (failure !== 'net::ERR_ABORTED') diagnostics.push(['requestfailed', failure, request.url()]);
  });
  await page.setViewportSize({ width, height: 812 });
  await page.goto(handoff.url);
  await page.getByText('Connected', { exact: true }).waitFor();
  return { ...seed, ...browser, apiRequests, fixture };
}

const nav = (page, name) => page.getByRole('button', { name, exact: true });
const text = (within, value) => within.getByText(value, { exact: true });

async function readGroup(page, value, label) {
  const grouping = page.getByLabel('Group by', { exact: true });
  await grouping.selectOption(value);
  const group = page.getByRole('table', { name: label, exact: true });
  const names = await group.getByRole('row').allTextContents();
  return names.slice(1);
}

test('Library combines governance facets, search and grouping at narrow width', async () => {
  const { page, diagnostics, apiRequests, fixture } = await connect();
  const initialActiveId = await page.evaluate(() => document.activeElement?.id ?? '');
  await nav(page, 'Library').click();
  await page.getByRole('table', { name: 'Indexed skills' }).waitFor();
  const search = page.getByRole('searchbox', { name: 'Filter skills' });
  const domainButton = page.locator('#group-bar button[data-group-key="domain"]');
  await domainButton.focus();
  await domainButton.press('Enter');
  const retainedFocus = await page.evaluate(() => ({
    key: document.activeElement?.dataset?.groupKey ?? '',
    pressed: document.activeElement?.getAttribute('aria-pressed') ?? '',
  }));
  const [, session] = await Promise.all([
    page.waitForResponse(res => new URL(res.url()).pathname === '/api/v1/snapshot' && res.ok()),
    seedSession(fixture),
  ]);
  // renderCatalog updates the session selector and grouped tables in the same render.
  await page.locator(`#session option[value="${session}"]`).waitFor({ state: 'attached' });
  await page.getByRole('table', { name: 'data', exact: true }).waitFor();
  const focusAfterRefresh = await page.evaluate(() => document.activeElement?.dataset?.groupKey ?? '');

  const domain = await readGroup(page, 'domain', 'data');
  const role = await readGroup(page, 'role', 'reviewer');
  const tier = await readGroup(page, 'scope_tier', 'global');
  const severity = await readGroup(page, 'severity', 'Blockers');
  await page.getByLabel('Domain', { exact: true }).selectOption('data');
  await page.getByLabel('Role', { exact: true }).selectOption('reviewer');
  await page.getByLabel('Scope tier', { exact: true }).selectOption('global');
  await page.getByLabel('Overlay', { exact: true }).selectOption('active');
  await search.fill('reviewer');
  const filtered = await readGroup(page, 'flat', 'Indexed skills');
  const filteredCounts = await page.locator('#group-bar button').allTextContents();
  await search.fill('no-such-skill-match');
  const emptyCounts = await page.locator('#group-bar button').allTextContents();
  const overflows = await page.evaluate(() => document.documentElement.scrollWidth > innerWidth);

  expect(initialActiveId).not.toBe('view-title');
  expect(apiRequests).not.toContain('/api/v1/metrics/summary');
  expect(retainedFocus).toEqual({ key: 'domain', pressed: 'true' });
  expect(focusAfterRefresh).toBe('domain');
  expect(domain).toHaveLength(2);
  expect(role).toEqual(domain);
  expect(tier).toHaveLength(3);
  expect(severity).toEqual([expect.stringContaining('pdf-tables')]);
  expect(filtered).toEqual([expect.stringContaining('Reviewed (untested)')]);
  expect(filtered[0]).toContain('extractpdf');
  expect(filteredCounts).toEqual(['Domain (1)', 'Role (2)', 'Scope tier (1)', 'Severity (1)', 'Flat (1)']);
  expect(emptyCounts).toEqual(['Domain (0)', 'Role (0)', 'Scope tier (0)', 'Severity (0)', 'Flat (0)']);
  expect(overflows).toBe(false);
  expect(diagnostics).toEqual([]);
});

async function auditRows(page) {
  const sections = {
    blockers: page.getByRole('table', { name: 'Blockers', exact: true }),
    collisions: page.getByRole('table', { name: 'Collisions', exact: true }),
    hygiene: page.getByRole('table', { name: 'Hygiene', exact: true }),
    active: page.getByRole('table', { name: 'Active aliases', exact: true }),
    quarantined: page.getByRole('table', { name: 'Quarantined overlays', exact: true }),
    observations: page.getByRole('table', { name: 'Advisory observations by scope' }),
  };
  await sections.observations.waitFor();
  const readRow = async ([key, table]) => [key, await table.getByRole('row').nth(1).getByRole('cell').allTextContents()];
  const rows = [];
  for (const entry of Object.entries(sections)) rows.push(await readRow(entry));
  return Object.fromEntries(rows);
}

test('Governance renders a real audit and scopes it to the selected worktree', async () => {
  const { page, diagnostics, sibling } = await connect({ seedSibling: true });
  await nav(page, 'Governance').click();
  const worktree = page.getByLabel('Worktree', { exact: true });
  await worktree.selectOption(sibling);
  await page.getByRole('cell', { name: sibling, exact: true }).waitFor();

  const rows = await auditRows(page);
  const required = await text(page, 'Refresh required').isVisible();
  const disclaimer = await page.getByText(/Advisory session observations only/).isVisible();
  const hygieneTotal = await text(page, 'Warnings 1 · Unique files 1').isVisible();
  const overlayTotal = await text(page, 'Enabled · 1 active / 1 quarantined').isVisible();

  expect(rows.blockers).toContain('INVALID_FRONTMATTER');
  expect(rows.collisions).toEqual([
    'global / pdf-extract', 'global / pdf-tables', 'Alternative', expect.stringMatching(/^\d+(\.\d+)?%$/),
    expect.stringContaining('tables'), 'pdf, tables', expect.any(String),
  ]);
  expect(rows.hygiene.slice(0, 3)).toEqual(['MISSING_KEYWORDS', '1', '1']);
  expect(rows.active).toEqual(['global / pdf-extract', 'global', 'extractpdf', 'Reviewed (untested)']);
  expect(rows.quarantined).toEqual([
    'global / pdf-tables', 'global', 'TEXT_DIGEST_MISMATCH', expect.stringContaining('digest'),
  ]);
  expect(rows.observations.slice(0, 5)).toEqual([sibling, 'codex', expect.any(String), '1', '1']);
  expect([required, disclaimer, hygieneTotal, overlayTotal]).toEqual([true, true, true, true]);
  expect(diagnostics).toEqual([]);
});

async function repairFromLibrary(page) {
  await nav(page, 'Library').click();
  const skill = page.getByRole('row').filter({ hasText: 'lint-notes' });
  await skill.getByRole('button', { name: 'Repair plan' }).click();
  return page.getByRole('region', { name: 'Skill inspection' });
}

test('Keyword repair previews a guarded edit and restores the exact backup', async () => {
  const { page, diagnostics, authorPath } = await connect();
  const inspector = await repairFromLibrary(page);
  const keywords = inspector.getByLabel('Keywords', { exact: true });
  const preview = nav(inspector, 'Preview plan');
  const apply = nav(inspector, 'Apply repair (creates backup)');
  await keywords.fill('markdown,  changelog ');
  await preview.click();
  await apply.waitFor();
  await keywords.fill('markdown, release notes');
  const invalidated = await apply.count();
  await preview.click();
  await apply.waitFor();
  const diff = await inspector.locator('pre').textContent();
  const beforeApply = await readFile(authorPath, 'utf8');

  await apply.click();
  await inspector.getByText(/^Repair applied\. Backup/).waitFor();
  const afterApply = await readFile(authorPath, 'utf8');
  await nav(inspector, 'Restore backup').click();
  await text(inspector, 'Backup restored.').waitFor();
  const restored = await readFile(authorPath, 'utf8');

  expect(invalidated).toBe(0);
  expect(diff).toContain('release notes');
  expect(beforeApply).toBe(authorSource);
  expect(afterApply).toContain('release notes');
  expect(afterApply.replace(/^keywords:.*\n/m, '')).toBe(authorSource);
  expect(restored).toBe(authorSource);
  expect(diagnostics).toEqual([]);
});

test('Governance tables sort multi-row hygiene metrics via keyboard controls and update aria-sort', async () => {
  const { page, diagnostics } = await connect({
    width: 1280,
    prepare: async fixture => {
      const root = join(fixture.home, '.agents', 'skills');
      await write(
        join(root, 'missing-ref-a', 'SKILL.md'),
        '---\nname: missing-ref-a\ndescription: Skill with missing ref one.\nkeywords: [refs]\n---\nSee [guide](references/missing-a.md).\n',
      );
      await write(
        join(root, 'missing-ref-b', 'SKILL.md'),
        '---\nname: missing-ref-b\ndescription: Skill with missing ref two.\nkeywords: [refs]\n---\nSee [guide](references/missing-b.md).\n',
      );
      await fixture.run(['index', 'refresh', '--json']);
    },
  });
  await nav(page, 'Governance').click();
  const hygiene = page.getByRole('table', { name: 'Hygiene', exact: true });
  await hygiene.waitFor();
  const warningsHeader = hygiene.locator('th').filter({ hasText: 'Warnings' });
  const sortButton = warningsHeader.getByRole('button', { name: 'Warnings' });

  const initialSort = await warningsHeader.getAttribute('aria-sort');
  const initialCodes = await hygiene.locator('tbody tr td:first-child').allTextContents();
  await sortButton.focus();
  await sortButton.press('Enter');
  const toggledSort = await warningsHeader.getAttribute('aria-sort');
  const toggledCodes = await hygiene.locator('tbody tr td:first-child').allTextContents();

  expect(initialSort).toBe('descending');
  expect(initialCodes).toEqual(['RESOURCE_MISSING_REF', 'MISSING_KEYWORDS']);
  expect(toggledSort).toBe('ascending');
  expect(toggledCodes).toEqual(['MISSING_KEYWORDS', 'RESOURCE_MISSING_REF']);
  expect(diagnostics).toEqual([]);
});
