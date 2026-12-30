import { element, emptyState, panel, pill, table } from '../../dashboard.js';
import { evidenceBadge, evidenceLabels } from './facets.js';

const code = value => element('code', value, 'code');
const list = values => values.join(', ') || 'None';
const skill = (root, id) => [root, id].filter(Boolean).join(' / ');
const identity = row => row.path || skill(row.scope_root_id, row.skill_id);

function section(title, columns, rows, summary, empty) {
  const content = rows.length ? table(title, columns, rows) : element('p', empty, 'empty-state empty-title');
  return panel(title, content, element('span', summary, 'muted'));
}

function blockers(rows) {
  return section('Blockers', [
    ['Code', row => code(row.code)], ['Target', row => skill(row.scope_root_id, row.skill_id)],
    ['Path', row => row.path ?? 'None'], ['Namespace', row => row.namespace ?? 'None'], ['Message', 'message'],
  ], rows, String(rows.length), 'No blockers');
}

function collisions(rows) {
  return section('Collisions', [
    ['Skill A', row => skill(row.scope_root_a, row.skill_a)],
    ['Skill B', row => skill(row.scope_root_b, row.skill_b)],
    ['Relation', row => pill(row.relation === 'alternative' ? 'Alternative' : 'Complement')],
    ['Overlap', row => `${row.overlap_bps / 100}%`],
    ['Shared terms', row => list(row.shared_terms)],
    ['Shared keywords', row => list(row.shared_keywords)], ['Reason', 'reason'],
  ], rows, String(rows.length), 'No collisions');
}

function hygiene(report) {
  const summary = `Warnings ${report.total_warnings} · Unique files ${report.unique_affected_files}`;
  return section('Hygiene', [
    ['Code', row => code(row.code)], ['Warnings', 'total_count'], ['Unique files', 'unique_files'],
    ['Sample paths', row => list(row.sample_paths)],
  ], report.by_code, summary, 'No hygiene warnings');
}

function banner(text, tone = '') {
  return element('p', text, `governance-banner ${tone}`);
}

function overlayList(title, columns, rows, empty) {
  const list = element('section', undefined, 'governance-list');
  list.append(element('h4', title),
    rows.length ? table(title, columns, rows) : element('p', empty, 'muted'));
  return list;
}

function overlay(overlayReport, digest) {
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
  const sections = [scope, blockers(audit.blockers), collisions(audit.collisions), hygiene(audit.hygiene),
    overlay(audit.overlay, audit.alias_set_digest), observations(audit.observations)];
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
