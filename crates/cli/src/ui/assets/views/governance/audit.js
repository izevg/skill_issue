import { element, emptyState, panel, pill, table } from '../../dashboard.js';
import { formatCompactCount, libraryHealth } from '../metrics/format.js';
import { ringGauge } from '../metrics/ring.js';
import { evidenceBadge, evidenceLabels } from './facets.js';

const code = value => element('code', value, 'code');
const list = values => values.join(', ') || 'None';
const skill = (root, id) => [root, id].filter(Boolean).join(' / ');
const identity = row => row.path || skill(row.scope_root_id, row.skill_id);
const sortPreferences = new Map();

function section(title, columns, rows, summary, empty) {
  const content = rows.length ? table(title, columns, rows) : element('p', empty, 'empty-state empty-title');
  return panel(title, content, element('span', summary, 'muted tabular'));
}

function compareSortValues(left, right, numeric) {
  if (numeric) return Number(left ?? 0) - Number(right ?? 0);
  return String(left ?? '').localeCompare(String(right ?? ''));
}

function sortedRows(rows, spec, dir) {
  const direction = dir === 'asc' ? 1 : -1;
  return rows.map((row, index) => ({ row, index }))
    .sort((left, right) => {
      const diff = compareSortValues(spec.sortBy(left.row), spec.sortBy(right.row), spec.numeric);
      return diff !== 0 ? diff * direction : left.index - right.index;
    })
    .map(item => item.row);
}

function fillSortableBody(body, columns, rows) {
  const fragment = document.createDocumentFragment();
  for (const record of rows) {
    const row = document.createElement('tr');
    for (const column of columns) {
      const cell = row.insertCell();
      const value = typeof column.render === 'function' ? column.render(record) : record[column.render];
      if (value instanceof Node) cell.append(value);
      else cell.textContent = value ?? '-';
    }
    fragment.append(row);
  }
  body.replaceChildren(fragment);
}

function updateSortHeaders(headers, active) {
  for (const [key, cell] of headers) {
    if (key !== active.key) cell.setAttribute('aria-sort', 'none');
    else cell.setAttribute('aria-sort', active.dir === 'asc' ? 'ascending' : 'descending');
  }
}

function buildSortableHeader(title, column, headers, onToggle) {
  const cell = element('th');
  cell.scope = 'col';
  if (!column.sortBy) {
    cell.textContent = column.label;
    return cell;
  }
  const button = element('button', column.label, 'sort-button');
  button.type = 'button';
  button.dataset.focusKey = `sort:${title}:${column.key}`;
  button.addEventListener('click', () => onToggle(column));
  cell.append(button);
  headers.set(column.key, cell);
  return cell;
}

function sortableTable(title, columns, rows, defaultSort) {
  const frame = element('div', undefined, 'table-frame');
  frame.dataset.wide = '';
  frame.tabIndex = 0;
  frame.setAttribute('role', 'region');
  frame.setAttribute('aria-label', title);
  frame.dataset.focusKey = title;
  const grid = element('table');
  grid.setAttribute('aria-label', title);
  const headRow = grid.createTHead().insertRow();
  const body = grid.createTBody();
  const headers = new Map();
  let active = sortPreferences.get(title) ?? defaultSort;

  const renderRows = () => {
    const spec = columns.find(column => column.key === active.key) ?? columns[0];
    updateSortHeaders(headers, active);
    fillSortableBody(body, columns, sortedRows(rows, spec, active.dir));
  };
  const onToggle = column => {
    const dir = active.key === column.key
      ? (active.dir === 'asc' ? 'desc' : 'asc')
      : (column.numeric ? 'desc' : 'asc');
    active = { key: column.key, dir };
    sortPreferences.set(title, active);
    renderRows();
  };

  for (const column of columns) headRow.append(buildSortableHeader(title, column, headers, onToggle));
  renderRows();
  frame.append(grid);
  return frame;
}

function sortableSection(title, columns, rows, summary, empty, defaultSort) {
  const content = rows.length
    ? sortableTable(title, columns, rows, defaultSort)
    : element('p', empty, 'empty-state empty-title');
  return panel(title, content, element('span', summary, 'muted tabular'));
}

function headlineCard(title, value, detail, tone) {
  const card = element('section', undefined, `gov-card tone-${tone}`);
  card.append(
    element('h3', title),
    element('p', value, 'gov-value'),
    element('p', detail, 'gov-detail'),
  );
  return card;
}

function ratioTone(ratio) {
  if (ratio === null) return 'neutral';
  if (ratio >= 0.9) return 'success';
  return ratio >= 0.7 ? 'warning' : 'danger';
}

function libraryHealthCard(audit) {
  const health = libraryHealth(audit);
  if (health === null) return null;
  const tone = ratioTone(health.ratio);
  const card = element('section', undefined, `gov-card tone-${tone}`);
  card.append(
    element('h3', 'Library health'),
    ringGauge({
      fraction: health.ratio,
      label: 'Library health',
      caption: `${formatCompactCount(health.healthy)} of ${formatCompactCount(health.total)} healthy skills`,
      tone,
    }),
  );
  return card;
}

function headline(audit) {
  const blockersCount = audit.blockers.length;
  const collisionsCount = audit.collisions.length;
  const warningsCount = audit.hygiene.total_warnings;
  const uniqueFiles = audit.hygiene.unique_affected_files;
  const fileUnit = uniqueFiles === 1 ? 'file' : 'files';
  const strip = element('div', undefined, 'gov-headline');
  strip.append(
    headlineCard('Blockers', formatCompactCount(blockersCount),
      blockersCount === 0 ? 'No blocking errors' : 'Requires resolution',
      blockersCount > 0 ? 'danger' : 'success'),
    headlineCard('Collisions', formatCompactCount(collisionsCount),
      collisionsCount === 0 ? 'No lexical overlap' : 'Review overlapping skills',
      collisionsCount > 0 ? 'warning' : 'success'),
    headlineCard('Hygiene', formatCompactCount(warningsCount),
      `${formatCompactCount(uniqueFiles)} unique ${fileUnit}`,
      warningsCount > 0 ? 'warning' : 'success'),
  );
  const healthCard = libraryHealthCard(audit);
  if (healthCard) strip.append(healthCard);
  return strip;
}

function blockers(rows) {
  return section('Blockers', [
    ['Code', row => code(row.code)], ['Target', row => skill(row.scope_root_id, row.skill_id)],
    ['Path', row => row.path ?? 'None'], ['Namespace', row => row.namespace ?? 'None'], ['Message', 'message'],
  ], rows, formatCompactCount(rows.length), 'No blockers');
}

function collisions(rows) {
  return sortableSection('Collisions', [
    { key: 'skill_a', label: 'Skill A', render: row => skill(row.scope_root_a, row.skill_a),
      sortBy: row => skill(row.scope_root_a, row.skill_a) },
    { key: 'skill_b', label: 'Skill B', render: row => skill(row.scope_root_b, row.skill_b),
      sortBy: row => skill(row.scope_root_b, row.skill_b) },
    { key: 'relation', label: 'Relation',
      render: row => pill(row.relation === 'alternative' ? 'Alternative' : 'Complement',
        row.relation === 'alternative' ? 'warn' : ''),
      sortBy: row => row.relation },
    { key: 'overlap', label: 'Overlap', render: row => `${row.overlap_bps / 100}%`,
      sortBy: row => row.overlap_bps, numeric: true },
    { key: 'shared_terms', label: 'Shared terms', render: row => list(row.shared_terms) },
    { key: 'shared_keywords', label: 'Shared keywords', render: row => list(row.shared_keywords) },
    { key: 'reason', label: 'Reason', render: 'reason' },
  ], rows, formatCompactCount(rows.length), 'No collisions', { key: 'overlap', dir: 'desc' });
}

function hygiene(report) {
  const summary = `Warnings ${report.total_warnings} · Unique files ${report.unique_affected_files}`;
  return sortableSection('Hygiene', [
    { key: 'code', label: 'Code', render: row => code(row.code), sortBy: row => row.code },
    { key: 'warnings', label: 'Warnings', render: 'total_count', sortBy: row => row.total_count, numeric: true },
    { key: 'unique_files', label: 'Unique files', render: 'unique_files',
      sortBy: row => row.unique_files, numeric: true },
    { key: 'sample_paths', label: 'Sample paths', render: row => list(row.sample_paths) },
  ], report.by_code, summary, 'No hygiene warnings', { key: 'warnings', dir: 'desc' });
}

function banner(text, tone = '') {
  return element('p', text, `governance-banner ${tone}`.trim());
}

function overlayList(title, columns, rows, empty) {
  const area = element('section', undefined, 'governance-list');
  area.append(element('h4', title),
    rows.length ? table(title, columns, rows) : element('p', empty, 'muted'));
  return area;
}

function overlay(overlayReport, digest) {
  if (!overlayReport.enabled && overlayReport.active_count === 0 && overlayReport.quarantined_count === 0) {
    const row = element('section', undefined, 'overlay-compact');
    row.setAttribute('aria-label', 'Alias Overlay');
    row.append(
      element('span', 'Alias overlay · Off'),
      element('span', 'Enable [aliases] in config.toml to manage portable aliases.', 'muted'),
    );
    return row;
  }
  const body = element('div', undefined, 'panel-body');
  const evidence = element('div', undefined, 'skill-description');
  evidence.append(...Object.entries(evidenceLabels).map(([key, label]) =>
    pill(`${label} ${overlayReport.evidence_breakdown[key]}`)));
  if (overlayReport.refresh_required) body.append(banner('Refresh required', 'warning'));
  body.append(element('p', `Alias set digest: ${overlayReport.alias_set_digest ?? digest}`, 'code'), evidence);
  const status = overlayReport.enabled ? 'Enabled' : 'Disabled';
  const summary = `${status} · ${overlayReport.active_count} active / ${overlayReport.quarantined_count} quarantined`;
  body.append(overlayList('Active aliases', [
    ['Target', identity], ['Namespace', 'namespace'], ['Aliases', row => list(row.aliases)],
    ['Evidence', row => evidenceBadge(row.evidence_status)],
  ], overlayReport.active, 'No active aliases'));
  body.append(overlayList('Quarantined overlays', [
    ['Target', identity], ['Namespace', 'namespace'], ['Reason code', row => code(row.reason_code)],
    ['Message', 'message'],
  ], overlayReport.quarantined, 'No quarantined overlays'));
  return panel('Alias Overlay & Evidence', body, element('span', summary, 'muted'));
}

function observations(report) {
  const body = element('div');
  body.append(banner(report.disclaimer));
  const columns = [
    ['Project', 'project_root'], ['Harness', 'harness_id'], ['Capability', 'capability'],
    ['Generation', 'context_generation'], ['Sessions', 'session_count'],
    ['Delivered', 'delivered_bindings'], ['Recommended', 'recommended_bindings'],
    ['Unknown', 'unknown_bindings'], ['Pinned', 'pinned_count'], ['Muted', 'muted_count'],
  ];
  body.append(report.by_scope.length ? table('Advisory observations by scope', columns, report.by_scope)
    : emptyState('No session observations', 'Recorded sessions in this scope appear here.'));
  return panel('Advisory Observations', body, element('span', `Sessions ${report.total_sessions}`, 'muted'));
}

export function governance({ audit, auditError }) {
  if (!audit) {
    const status = auditError
      ? emptyState('Governance unavailable', auditError)
      : emptyState('Loading governance', 'Reading the scoped catalog audit.');
    status.setAttribute('role', 'status');
    return [panel('Catalog audit', status)];
  }
  const scope = element('p', audit.project_root, 'code muted');
  const sections = [
    scope, headline(audit), blockers(audit.blockers), collisions(audit.collisions),
    hygiene(audit.hygiene), overlay(audit.overlay, audit.alias_set_digest), observations(audit.observations),
  ];
  if (auditError) sections.unshift(banner(`Refresh failed. Showing the last audit. ${auditError}`, 'warning'));
  return sections;
}

export function auditReader(state, read, show) {
  let request;
  function cancel() { request?.abort(); }
  async function refresh() {
    cancel();
    request = new AbortController();
    const { signal } = request;
    const scope = state.worktree ? '?' + new URLSearchParams({ project_root: state.worktree }) : '';
    try {
      const report = await read('governance' + scope, { signal });
      signal.throwIfAborted();
      state.audit = report;
      state.auditError = '';
    } catch (error) {
      if (signal.aborted) return;
      state.auditError = error.message;
    }
    show();
  }
  return { cancel, refresh };
}
