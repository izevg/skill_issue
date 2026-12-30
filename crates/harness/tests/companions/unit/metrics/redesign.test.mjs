// @vitest-environment happy-dom

import { expect, test } from 'vitest';
import { overview } from '../../../../../cli/src/ui/assets/dashboard.js';
import { governance as renderGovernance } from '../../../../../cli/src/ui/assets/views/governance/audit.js';
import { renderGroupBar } from '../../../../../cli/src/ui/assets/views/governance/facets.js';
import {
  formatCompactCount as webFormatCount,
  formatDurationMs as webFormatDuration,
  formatPercent as webFormatPercent,
  libraryHealth,
  partitionSessionSkills as webPartition,
  savingsRatio as webSavingsRatio,
} from '../../../../../cli/src/ui/assets/views/metrics/format.js';
import { ringGauge } from '../../../../../cli/src/ui/assets/views/metrics/ring.js';
import { parseGovernance } from '../../../../src/plugins/orca/plugin/src/governance/report.ts';
import auditFixture from '../../fixtures/governance/report.json';
import {
  clampPastTimestamp,
  formatCompactCount as orcaFormatCount,
  formatDurationMs as orcaFormatDuration,
  formatLatencyPair,
  formatPercent as orcaFormatPercent,
  partitionSessionSkills as orcaPartition,
  savingsRatio as orcaSavingsRatio,
} from '../../../../src/plugins/orca/plugin/src/metrics/format.ts';

test('clampPastTimestamp never returns a timestamp ahead of current time', () => {
  const now = 1_750_000_000_000;
  const futureSkew = now + 33_000;
  const past = now - 5_000;

  const clampedFuture = clampPastTimestamp(futureSkew, now);
  const clampedPast = clampPastTimestamp(past, now);

  expect(clampedFuture).toBe(now);
  expect(clampedPast).toBe(past);
});

test('compact number and duration formatters produce scannable units with latency labels', () => {
  const numbers = [10_594_148, 11_585_817, 975_490, 200_070, 16_200, 42, 0];

  const orcaFormatted = numbers.map(orcaFormatCount);
  const webFormatted = numbers.map(webFormatCount);
  const durations = [42, 1_012, 1_707].map(orcaFormatDuration);
  const webDurations = [42, 1_012, 1_707].map(webFormatDuration);
  const latency = formatLatencyPair(1_012, 1_707);
  const pct = [orcaFormatPercent(10_594_148, 11_585_817), webFormatPercent(10_594_148, 11_585_817)];

  expect(orcaFormatted).toEqual(['10.6M', '11.6M', '975K', '200K', '16.2K', '42', '0']);
  expect(webFormatted).toEqual(orcaFormatted);
  expect(durations).toEqual(['42 ms', '1.0s', '1.7s']);
  expect(webDurations).toEqual(durations);
  expect(latency).toBe('p50 1.0s · p95 1.7s');
  expect(pct).toEqual(['91.4%', '91.4%']);
});

test('signed net savings keep negative overruns while clamping only ring geometry', () => {
  const orcaNegative = orcaSavingsRatio(-561, 174);
  const webNegative = webSavingsRatio(-561, 174);
  const zeroBaseline = [orcaSavingsRatio(50, 0), webSavingsRatio(50, 0)];
  const missingBaseline = [orcaSavingsRatio(50, null), webSavingsRatio(50, null)];
  const node = ringGauge({ fraction: webNegative, label: 'Token savings (24h global)', caption: '-561 of 174 (overrun)', tone: 'accent' });

  expect(orcaFormatPercent(-561, 174)).toBe('-322.4%');
  expect(webFormatPercent(-561, 174)).toBe('-322.4%');
  expect(orcaNegative).toBeCloseTo(-561 / 174, 6);
  expect(webNegative).toBeCloseTo(-561 / 174, 6);
  expect(zeroBaseline).toEqual([null, null]);
  expect(missingBaseline).toEqual([null, null]);
  expect(node.className).toContain('tone-danger');
  expect(node.querySelector('svg').getAttribute('aria-label')).toBe('Token savings (24h global): -322.4%');
  expect(node.querySelector('.ring-arc').getAttribute('stroke-dashoffset')).toBe('100.00');
  expect(node.querySelector('.ring-value').textContent).toBe('-322.4%');
});

test('libraryHealth excludes malformed non-winners and deduplicates overlapping diagnostics', () => {
  const winners = Array.from({ length: 7 }, (_, index) => ({
    scope_root_id: 'global',
    skill_id: `skill-${index}`,
    path: `skill-${index}/SKILL.md`,
    overlay_status: index === 0 ? 'quarantined' : 'none',
    validation_issues: index === 0 ? [{ severity: 'warning', code: 'MISSING_KEYWORDS' }] : [],
  }));
  const excludedOnly = {
    blockers: [{ scope_root_id: 'global', skill_id: null, path: 'broken/SKILL.md', code: 'INVALID_FRONTMATTER' }],
    hygiene: { total_warnings: 0, unique_affected_files: 0, by_code: [] },
    facets: { skills: winners.map(skill => ({ ...skill, overlay_status: 'none', validation_issues: [] })) },
  };
  const overlapped = {
    blockers: [
      { scope_root_id: 'global', skill_id: 'skill-0', path: 'skill-0/SKILL.md', code: 'TEXT_DIGEST_MISMATCH' },
      { scope_root_id: 'global', skill_id: 'skill-0', path: 'skill-0/SKILL.md', code: 'INVALID_FRONTMATTER' },
    ],
    hygiene: { total_warnings: 1, unique_affected_files: 1, by_code: [{ sample_paths: ['skill-0/SKILL.md'] }] },
    facets: { skills: winners },
  };
  const serverExact = { ...excludedOnly, facets: { ...excludedOnly.facets, healthy_skills: 7 } };

  expect(libraryHealth(excludedOnly)).toEqual({ healthy: 7, total: 7, ratio: 1 });
  expect(libraryHealth(overlapped)).toEqual({ healthy: 6, total: 7, ratio: 6 / 7 });
  expect(libraryHealth(serverExact)).toEqual({ healthy: 7, total: 7, ratio: 1 });
});

const pdf = { scope_root_id: 'global', skill_id: 'pdf-extract', path: 'skills/pdf-extract/SKILL.md' };
const duplicate = { ...pdf, path: 'skills/other/pdf-extract/SKILL.md' };

test.each([
  [duplicate, 'Healthy'],
  [{ ...pdf, scope_root_id: 'project' }, 'Healthy'],
  [{ ...pdf, skill_id: 'other' }, 'Healthy'],
  [{ ...pdf, skill_id: null }, 'Blockers'],
  [{ ...pdf, path: null }, 'Blockers'],
  [pdf, 'Blockers'],
])('Web and Orca match blockers to visible winners by file or pathless slot %j', (target, severity) => {
  const blockers = [{ ...target, code: 'BLOCKED', message: 'Catalog blocker' }];
  const facets = { skills: [{ ...pdf, roles: [] }] };
  const audit = { ...auditFixture.governance, blockers, facets };

  const web = libraryHealth(audit);
  const orca = parseGovernance(audit, { skills: [] });

  expect(web.healthy).toBe(severity === 'Healthy' ? 1 : 0);
  expect(orca.skills[0].severity).toBe(severity);
});

test.each([[duplicate, 'Healthy'], [pdf, 'Warnings']])('Scoped warnings follow the winning file %j', (file, severity) => {
  const validation_issues = [{ ...file, severity: 'warning' }];
  const facets = { skills: [{ ...pdf, roles: [], validation_issues }] };
  const hygiene = { ...auditFixture.governance.hygiene, by_code: [{ sample_paths: [pdf.path] }] };
  const audit = { ...auditFixture.governance, facets, hygiene };
  const diagnosed = { skills: [{ ...file, validation_issues }] };

  const web = libraryHealth(audit);
  const orca = parseGovernance(audit, diagnosed);

  expect(web.healthy).toBe(severity === 'Healthy' ? 1 : 0);
  expect(orca.skills[0].severity).toBe(severity);
});

test('Orca session partition admits only actionable or pinned skills to primary rows', () => {
  const rows = [
    { root: 'global', id: 'resume-null', standing: 'unknown', reason: null, probability: null, coherence: null, tier: null, pinned: false, muted: false },
    { root: 'global', id: 'high-unknown', standing: 'unknown', reason: null, probability: 9400, coherence: null, tier: null, pinned: false, muted: false },
    { root: 'global', id: 'rec-low', standing: 'recommended', reason: 'match', probability: 6200, coherence: null, tier: 'recommended', pinned: false, muted: false },
    { root: 'global', id: 'delivered-top', standing: 'delivered', reason: 'used', probability: 8800, coherence: null, tier: 'required', pinned: false, muted: false },
    { root: 'global', id: 'rec-high', standing: 'recommended', reason: 'match', probability: 9100, coherence: null, tier: 'required', pinned: false, muted: false },
    { root: 'global', id: 'pinned-unknown', standing: 'unknown', reason: 'abstain', probability: 100, coherence: null, tier: 'abstain', pinned: true, muted: false },
    { root: 'global', id: 'load-req', standing: 'load_requested', reason: 'loading', probability: 7500, coherence: null, tier: 'required', pinned: false, muted: false },
  ];

  const { primary, abstained } = orcaPartition(rows);

  expect(primary.map(skill => skill.id)).toEqual(['delivered-top', 'load-req', 'rec-high', 'rec-low', 'pinned-unknown']);
  expect(abstained.map(skill => skill.id)).toEqual(['high-unknown', 'resume-null']);
});

test('Web UI session partition routes unpinned unknown and discovered rows to secondary regardless of score', () => {
  const rows = [
    { scope_root_id: 'global', skill_id: 'resume-null', delivery_state: 'unknown', last_reason: null, last_probability_bps: null, last_tier: null, pinned: false },
    { scope_root_id: 'global', skill_id: 'high-unknown', delivery_state: 'unknown', last_reason: null, last_probability_bps: 9100, last_tier: null, pinned: false },
    { scope_root_id: 'global', skill_id: 'ctf-rev', delivery_state: 'discovered', last_reason: null, last_probability_bps: null, last_tier: null, pinned: false },
    { scope_root_id: 'global', skill_id: 'antislop', delivery_state: 'recommended', last_reason: 'required_match', last_probability_bps: 9200, last_tier: 'required', pinned: false },
    { scope_root_id: 'global', skill_id: 'motion-router', delivery_state: 'delivered', last_reason: 'required_match', last_probability_bps: 8500, last_tier: 'required', pinned: false },
  ];

  const { primary, abstained } = webPartition(rows);

  expect(primary.map(skill => skill.skill_id)).toEqual(['motion-router', 'antislop']);
  expect(abstained.map(skill => skill.skill_id)).toEqual(['high-unknown', 'ctf-rev', 'resume-null']);
});

test('Overview token card labels 24h global scope and distinguishes unavailable accounting from an empty window', () => {
  const base = { sessions: [], skills: [], health: {}, events: [], worktree: '' };
  const client = { runDoctor: () => {}, openSession: () => {}, testPrompt: () => {} };
  const renderCard = metrics => {
    const box = document.createElement('div');
    box.append(...overview({ ...base, metrics }, client));
    return box.textContent;
  };

  const unavailable = renderCard(null);
  const emptyWindow = renderCard({ net_tokens_saved_est: null, static_baseline_est: null, scorer_tokens_est: null });
  const overrun = renderCard({ net_tokens_saved_est: -776, static_baseline_est: 94, scorer_tokens_est: 120 });

  expect(unavailable).toContain('Token savings (24h global)');
  expect(unavailable).toContain('Token accounting unavailable');
  expect(emptyWindow).toContain('No completed sessions in the last 24h');
  expect(overrun).toContain('-825.5%');
  expect(overrun).toContain('-776 of 94 (overrun)');
});

test('ringGauge builds pure SVG DOM nodes without inline style attributes', () => {
  const node = ringGauge({ fraction: 0.914, label: 'Token savings', caption: '10.6M of 11.6M', tone: 'success' });

  const svg = node.querySelector('svg');
  const arc = node.querySelector('.ring-arc');
  const styled = node.querySelector('[style]');

  expect(svg.getAttribute('aria-label')).toBe('Token savings: 91.4%');
  expect(arc.getAttribute('pathLength')).toBe('100');
  expect(arc.getAttribute('stroke-dashoffset')).toBe('8.60');
  expect(styled).toBeNull();
});

test('renderGroupBar preserves focused button nodes across re-renders and shows zero counts when empty', () => {
  const bar = document.createElement('div');
  const select = document.createElement('select');
  document.body.append(bar);
  const skills = [{ domain: 'workflow', roles: ['operator'], scope_tier: 'global', validation_issues: [] }];

  renderGroupBar(bar, select, skills, 'domain', () => {});
  const domainButton = bar.querySelector('button[data-group-key="domain"]');
  domainButton.focus();
  renderGroupBar(bar, select, [], 'domain', () => {});

  expect(document.activeElement).toBe(domainButton);
  expect(domainButton.textContent).toBe('Domain (0)');
  expect(bar.querySelector('button[data-group-key="flat"]').textContent).toBe('Flat (0)');
  bar.remove();
});

test('Governance Web UI renders compact disabled overlay and keyboard-sortable numeric tables with stable ties', () => {
  const audit = {
    project_root: '/fixture/workspace',
    alias_set_digest: 'sha256:empty',
    blockers: [],
    collisions: [
      { scope_root_a: 'global', skill_a: 'alpha', scope_root_b: 'global', skill_b: 'beta', relation: 'complement', overlap_bps: 4200, shared_terms: ['a'], shared_keywords: [], reason: 'r1' },
      { scope_root_a: 'global', skill_a: 'gamma', scope_root_b: 'global', skill_b: 'delta', relation: 'alternative', overlap_bps: 8100, shared_terms: ['b'], shared_keywords: [], reason: 'r2' },
      { scope_root_a: 'global', skill_a: 'zeta', scope_root_b: 'global', skill_b: 'eta', relation: 'complement', overlap_bps: 4200, shared_terms: ['c'], shared_keywords: [], reason: 'r3' },
    ],
    hygiene: {
      total_warnings: 6,
      unique_affected_files: 4,
      by_code: [
        { code: 'MIXED_LINE_ENDINGS', total_count: 1, unique_files: 1, sample_paths: ['a/SKILL.md'] },
        { code: 'MISSING_KEYWORDS', total_count: 5, unique_files: 3, sample_paths: ['b/SKILL.md'] },
      ],
    },
    facets: { healthy_skills: 1, skills: [{ scope_root_id: 'global', skill_id: 'antislop', overlay_status: 'none', validation_issues: [] }] },
    overlay: {
      enabled: false, refresh_required: false, active_count: 0, quarantined_count: 0,
      evidence_breakdown: { operator_reviewed_untested: 0, local_replay_verified: 0, stale_unverified: 0 },
      active: [], quarantined: [],
    },
    observations: { disclaimer: 'Advisory only', total_sessions: 0, by_scope: [] },
  };

  const container = document.createElement('div');
  container.append(...renderGovernance({ audit, auditError: '' }));
  const collisionTable = container.querySelector('table[aria-label="Collisions"]');
  const overlapHeader = [...collisionTable.querySelectorAll('th')].find(cell => cell.textContent.includes('Overlap'));
  const descOrder = [...collisionTable.querySelectorAll('tbody tr')].map(row => row.cells[0].textContent);
  overlapHeader.querySelector('button').click();
  const ascOrder = [...collisionTable.querySelectorAll('tbody tr')].map(row => row.cells[0].textContent);

  expect(container.textContent).toContain('Alias overlay · Off');
  expect(container.textContent).not.toContain('Reviewed (untested) 0');
  expect(descOrder).toEqual(['global / gamma', 'global / alpha', 'global / zeta']);
  expect(overlapHeader.getAttribute('aria-sort')).toBe('ascending');
  expect(ascOrder).toEqual(['global / alpha', 'global / zeta', 'global / gamma']);
});
