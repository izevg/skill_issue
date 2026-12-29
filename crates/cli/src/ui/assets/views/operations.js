import { action, doctorControl, element, emptyState, panel, pill, probeText, table } from '/dashboard.js';

function worktreeEntry(session, client) {
  const entry = element('div', undefined, 'worktree-entry');
  entry.append(element('span', session.worktree_path ?? '-', 'code'),
    action('Inspect session', () => client.openSession(session.session_pk),
      false, `worktree:${session.session_pk}`));
  return entry;
}

export function repairView(plan, onApply) {
  if (!plan.target) {
    return [element('p', 'No automatic frontmatter repair is needed for this skill. Review warnings in the Library list.')];
  }
  const { target } = plan;
  const diff = element('pre', plan.frontmatter_diff);
  diff.tabIndex = 0;
  const applyButton = action('Apply repair (creates backup)', () => onApply(plan), false, 'apply-repair');
  applyButton.classList.add('primary');
  return [
    element('p', `${target.scope_root_id} / ${target.skill_id} · ${target.canonical_path}`, 'code'),
    element('p', `Plan ID ${plan.plan_id}`, 'code'),
    element('p', `Pre-image ${plan.pre_image_sha256}`, 'code'),
    element('p', `Post-image ${plan.post_image_sha256}`, 'code'),
    diff,
    applyButton,
  ];
}

export function worktrees(state, client) {
  const scoped = state.worktree
    ? state.sessions.filter(session => session.worktree_path === state.worktree)
    : state.sessions;
  const columns = [
    ['Worktree', session => worktreeEntry(session, client)], ['Harness', 'harness_id'], ['Session', 'host_session_id'],
    ['Child', 'child_id_opt'], ['Phase', session => pill(session.active_phase ?? '-')],
    ['Generation', session => pill(session.context_generation ?? '-')],
  ];
  const content = scoped.length ? table('Worktree sessions', columns, scoped) :
    emptyState('No worktree sessions', 'Sessions appear here when a configured harness records activity.');
  const area = panel('Worktree sessions', content);
  area.classList.add('worktree-panel');
  return [area];
}

function yesNo(value) {
  return pill(value ? 'Yes' : 'No', value ? 'ready' : '');
}

function diagnosticDetails(report) {
  const details = element('details');
  const summary = element('summary', 'Doctor report');
  details.dataset.disclosure = 'doctor-report';
  summary.dataset.focusKey = 'doctor-report';
  details.append(summary, element('pre', JSON.stringify(report, null, 2)));
  return details;
}

function readiness(report) {
  if (!report) return [element('p', 'Doctor report unavailable.', 'muted')];
  const children = [pill(report.global_root_present ? 'Global skill root available' : 'Global skill root missing',
    report.global_root_present ? 'ready' : 'issue')];
  if (report.harnesses?.length) {
    children.push(table('Harness readiness', [
      ['Harness', 'harness_id'], ['Scope', 'scope'], ['Detected', item => yesNo(item.detected)],
      ['Installed', item => yesNo(item.installed)], ['Divergent roots', item => item.divergent_skill_roots.join(', ') || '—'],
    ], report.harnesses));
  }
  if (report.remediation_hints?.length) {
    const list = element('ul');
    list.append(...report.remediation_hints.map(hint => element('li', hint)));
    children.push(list);
  }
  children.push(diagnosticDetails(report));
  return children;
}

export function setup(state, client) {
  const { doctor, health, snippet } = state;
  const report = element('div', undefined, 'panel-body');
  report.append(element('p', probeText(doctor, health)), ...readiness(doctor));
  const config = element('div', undefined, 'panel-body');
  config.append(element('p', 'Add this action to your T3 project configuration.'));
  config.append(snippet ? element('pre', snippet) : element('p', 'Configuration snippet unavailable.', 'muted'));
  return [
    panel('Doctor readiness', report, doctorControl(state, client)),
    panel('t3.json', config, action('Copy t3.json', () => client.copy(snippet), !snippet)),
  ];
}
