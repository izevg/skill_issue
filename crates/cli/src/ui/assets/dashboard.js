export function element(tag, text) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  return node;
}

function table(columns, records, actions) {
  const grid = element('table');
  const heading = grid.createTHead().insertRow();
  for (const [label] of columns) {
    const cell = element('th', label);
    cell.scope = 'col';
    heading.append(cell);
  }
  const body = grid.createTBody();
  for (const record of records) {
    const row = body.insertRow();
    for (const [, key] of columns) {
      const value = record[key];
      const cell = row.insertCell();
      if (key === 'actions') cell.append(...actions(record));
      else cell.textContent = value ?? '—';
    }
  }
  return grid;
}

function section(title, ...contents) {
  const area = element('section');
  area.append(element('h2', title), ...contents);
  return area;
}

function action(label, run, disabled = false) {
  const button = element('button', label);
  button.type = 'button';
  button.disabled = disabled;
  button.addEventListener('click', run);
  return button;
}

function doctorControl(state, client) {
  return action(state.runningDoctor ? 'Running Doctor…' : 'Run Doctor',
    client.runDoctor, state.runningDoctor);
}

function probeText(doctor, health) {
  if (health.circuit_breaker === 'open') return 'Circuit breaker open';
  const probe = doctor?.probe;
  if (probe?.status === 'ok') return 'Reachable at last probe';
  if (probe?.reason) return `${probe.status}: ${probe.reason}`;
  return 'Awaiting a live probe';
}

function diagnosticDetails(report) {
  const details = element('details');
  details.append(element('summary', 'Doctor report'), element('pre', JSON.stringify(report, null, 2)));
  return details;
}

function liveEvents(events) {
  const columns = [
    ['Sequence', 'id'], ['Event', 'type'], ['Skill', 'skill'], ['Delivery', 'delivery'],
  ];
  return section('Live events', events.length
    ? table(columns, events.slice().reverse())
    : element('p', 'Waiting for new events.'));
}

function overview(state, client) {
  const { session, health, doctor } = state;
  const scorer = health.model_pin ?? 'Model pin unavailable';
  const summary = section('Scorer', element('p', `${scorer} · ${probeText(doctor, health)}`),
    doctorControl(state, client));
  if (doctor) summary.append(diagnosticDetails(doctor));
  const events = liveEvents(state.events);
  if (!session) return [summary, element('p', 'Select a session to see its skills and token savings.'), events];

  const savings = session.net_tokens_saved_est ?? 'Unavailable';
  const skills = session.skills.length ? table([
    ['Skill', 'skill_id'], ['Scope', 'scope_root_id'], ['Delivery', 'delivery_state'],
    ['Delivered via', 'delivered_via'], ['Score (bps)', 'last_probability_bps'],
    ['Smoothed score (bps)', 'ema_probability_bps'], ['Routing reason', 'last_reason'],
  ], session.skills) : element('p', 'This session has no tracked skills.');
  return [summary, section('Session activity',
    element('p', `Phase: ${session.active_phase} · Estimated net tokens saved: ${savings}`), skills), events];
}

function setting(session, field, skill) {
  return session?.[field]?.some(([root, id]) => root === skill.scope_root_id && id === skill.skill_id);
}

function libraryActions(skill, state, client) {
  const available = skill.available && !!skill.skill_id;
  const pinned = !!setting(state.session, 'pinned_skills', skill);
  const muted = !!setting(state.session, 'muted_skills', skill);
  const disabled = !available || !state.session;
  return [
    action('Preview', () => client.inspect('preview', skill), !available),
    action(pinned ? 'Unpin' : 'Pin', () => client.toggle(state.session, skill, 'pin', !pinned), disabled),
    action(muted ? 'Unmute' : 'Mute', () => client.toggle(state.session, skill, 'mute', !muted), disabled),
    ...(skill.validation_issues.length && skill.skill_id
      ? [action('Repair plan', () => client.inspect('repair', skill))] : []),
  ];
}

function library(state, client) {
  const records = state.skills.map(skill => ({
    ...skill,
    issues: skill.validation_issues.map(issue => `${issue.code} (${issue.severity})`).join(', '),
  }));
  if (!records.length) return [element('p', 'No indexed skills for this project.')];
  return [table([
    ['Skill', 'name'], ['ID', 'skill_id'], ['Scope', 'scope_root_id'],
    ['Path', 'path'], ['Fingerprint', 'content_fingerprint'], ['Validation', 'issues'],
    ['Actions', 'actions'],
  ], records, skill => libraryActions(skill, state, client))];
}

function worktrees(state) {
  const columns = [
    ['Worktree', 'worktree_path'], ['Harness', 'harness_id'], ['Session', 'host_session_id'],
    ['Child', 'child_id_opt'], ['Phase', 'active_phase'], ['Generation', 'context_generation'],
  ];
  return [state.sessions.length ? table(columns, state.sessions) : element('p', 'No worktree sessions yet.')];
}

function readiness(report) {
  if (!report) return element('p', 'Doctor report unavailable.');
  const contents = [element('p', report.global_root_present ? 'Global skill root available' : 'Global skill root missing')];
  if (report.harnesses?.length) {
    const rows = report.harnesses.map(item => ({
      ...item, detected: item.detected ? 'Yes' : 'No', installed: item.installed ? 'Yes' : 'No',
      roots: item.divergent_skill_roots.join(', '),
    }));
    contents.push(table([
      ['Harness', 'harness_id'], ['Scope', 'scope'], ['Detected', 'detected'],
      ['Installed', 'installed'], ['Divergent roots', 'roots'],
    ], rows));
  }
  if (report.remediation_hints?.length) {
    const list = element('ul');
    list.append(...report.remediation_hints.map(hint => element('li', hint)));
    contents.push(list);
  }
  const fragment = document.createDocumentFragment();
  fragment.append(...contents);
  return fragment;
}

function setup(state, client) {
  const { doctor, health, snippet } = state;
  return [
    section('Doctor', element('p', probeText(doctor, health)), doctorControl(state, client),
      readiness(doctor), ...(doctor ? [diagnosticDetails(doctor)] : [])),
    section('t3.json', element('pre', snippet),
      action('Copy t3.json', () => client.copy(snippet), !snippet)),
  ];
}

const views = { overview, library, worktrees, setup };

export function render(page, state, client) {
  return views[page](state, client);
}
