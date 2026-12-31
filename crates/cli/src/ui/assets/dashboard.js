import {
  formatCompactCount, formatDurationMs, partitionSessionSkills, savingsRatio, savingsTone,
} from './views/metrics/format.js';
import { ringGauge } from './views/metrics/ring.js';

export function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

export function action(label, run, disabled = false, focusKey = label) {
  const button = element('button', label);
  button.type = 'button';
  button.disabled = disabled;
  button.dataset.focusKey = focusKey;
  button.addEventListener('click', run);
  return button;
}

export function pill(label, tone = '') {
  return element('span', label, `pill ${tone}`.trim());
}

function updateCell(cell, value) {
  if (value instanceof Node) cell.append(value);
  else cell.textContent = value ?? '-';
}

export function table(title, columns, records, layout = 'wide') {
  const frame = element('div', undefined, 'table-frame');
  if (layout === 'wide') {
    frame.dataset.wide = '';
    frame.tabIndex = 0;
    frame.setAttribute('role', 'region');
    frame.setAttribute('aria-label', title);
    frame.dataset.focusKey = title;
  } else {
    frame.classList.add('library-table');
  }
  const grid = element('table');
  grid.setAttribute('aria-label', title);
  const heading = grid.createTHead().insertRow();
  for (const [label] of columns) {
    const cell = element('th', label);
    cell.scope = 'col';
    heading.append(cell);
  }
  const body = grid.createTBody();
  for (const record of records) {
    const row = body.insertRow();
    row.classList.toggle('new-event', record.newEvent === true);
    for (const [, content] of columns) {
      updateCell(row.insertCell(), typeof content === 'function' ? content(record) : record[content]);
    }
  }
  frame.append(grid);
  return frame;
}

export function panel(title, content, control) {
  const area = element('section', undefined, 'panel');
  const heading = element('div', undefined, 'panel-header');
  heading.append(element('h3', title));
  if (control) heading.append(control);
  area.append(heading, content);
  return area;
}

export function emptyState(title, hint) {
  const area = element('div', undefined, 'empty-state');
  area.append(element('p', title, 'empty-title'), element('p', hint, 'muted'));
  return area;
}

export function sessionLabel(session) {
  return [session.harness_id, session.host_session_id, session.child_id_opt].filter(Boolean).join(' / ');
}

export function doctorControl(state, client) {
  return action(state.runningDoctor ? 'Running Doctor…' : 'Run Doctor',
    client.runDoctor, state.runningDoctor, 'doctor');
}

export function probeText(doctor, health) {
  if (health.circuit_breaker === 'open') return 'Circuit breaker open';
  const probe = doctor?.probe;
  if (probe?.status === 'ok') return 'Reachable at last probe';
  if (probe?.reason) return `${probe.status}: ${probe.reason}`;
  return 'Awaiting a live probe';
}

const number = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
const displayNumber = value => value == null ? '-' : number.format(value);

function metric(title, ...content) {
  const card = element('section', undefined, 'metric');
  card.append(element('h3', title), ...content);
  return card;
}

function scopedSessions(state) {
  return state.worktree
    ? state.sessions.filter(session => session.worktree_path === state.worktree)
    : state.sessions;
}

function statPair(label, value) {
  const span = element('span');
  span.append(`${label} `, element('strong', value));
  return span;
}

function tokenSavingsPairs(saved, baseline, scorer) {
  const pair = element('div', undefined, 'metric-pair');
  pair.append(
    statPair('Saved', formatCompactCount(saved)),
    statPair('Baseline', formatCompactCount(baseline)),
  );
  if (scorer !== null) pair.append(statPair('Scorer', formatCompactCount(scorer)));
  return pair;
}

function tokenMetricCard(tokenMetrics) {
  const title = 'Token savings (24h global)';
  if (!tokenMetrics || typeof tokenMetrics !== 'object') {
    return metric(title,
      element('p', '-', 'metric-value metric-number'),
      element('p', 'Token accounting unavailable', 'metric-description'));
  }
  const saved = tokenMetrics.net_tokens_saved_est ?? null;
  const baseline = tokenMetrics.static_baseline_est ?? null;
  const scorer = tokenMetrics.scorer_tokens_est ?? null;
  const ratio = savingsRatio(saved, baseline);
  if (ratio !== null) {
    const suffix = saved < 0 ? ' (overrun)' : '';
    return metric(title,
      ringGauge({
        fraction: ratio,
        label: title,
        caption: `${formatCompactCount(saved)} of ${formatCompactCount(baseline)}${suffix}`,
        tone: savingsTone(ratio),
      }),
      tokenSavingsPairs(saved, baseline, scorer));
  }
  const detail = scorer !== null
    ? `Scorer ${formatCompactCount(scorer)} tokens`
    : 'No completed sessions in the last 24h';
  return metric(title,
    element('p', formatCompactCount(saved), 'metric-value metric-number'),
    element('p', detail, 'metric-description metric-number'));
}

function metrics(state, client) {
  const { health, doctor, metrics: tokenMetrics } = state;
  const scorer = health.model_pin ?? 'Model pin unavailable';
  const issues = health.issue_count === 1 ? 'issue' : 'issues';
  const sessions = scopedSessions(state);
  const strip = element('div', undefined, 'metrics');
  strip.append(
    metric('Scorer',
      element('p', `${scorer} · ${probeText(doctor, health)}`, 'scorer-detail'),
      doctorControl(state, client)),
    tokenMetricCard(tokenMetrics),
    metric('Library',
      element('p', formatCompactCount(health.indexed_skills), 'metric-value metric-number'),
      element('p', 'Indexed skills', 'metric-description'),
      pill(`${formatCompactCount(health.issue_count)} ${issues}`, health.issue_count ? 'issue' : 'ready')),
    metric('Latency & Sessions',
      element('p', formatDurationMs(health.p50_ms), 'metric-value metric-number'),
      element('p', `p50 · p95 ${formatDurationMs(health.p95_ms)}`, 'metric-description metric-number'),
      pill(`${formatCompactCount(sessions.length)} ${sessions.length === 1 ? 'session' : 'sessions'}`)),
  );
  return strip;
}

function liveEvents(state) {
  const columns = [
    ['Sequence', 'id'], ['Event', 'type'], ['Skill', 'skill'], ['Delivery', 'delivery'],
  ];
  const rows = state.events.slice().reverse().map(event => ({
    ...event, newEvent: state.newEvents?.has(event.id),
  }));
  const content = rows.length ? table('Live event log', columns, rows) :
    emptyState('Waiting for new events', 'New recommendations and deliveries appear here as they happen.');
  return panel('Live events', content);
}

function sessionPicker(sessions, client) {
  if (!sessions.length) {
    return emptyState('No recorded sessions',
      'Start a session in a configured harness. It will appear when skill-issue records activity.');
  }
  const empty = emptyState('Choose a recent session',
    'Inspect its routing decisions, delivery counts, and estimated token savings.');
  const choices = element('ul', undefined, 'session-cards');
  const recent = sessions.toSorted((left, right) => right.updated_at_ms - left.updated_at_ms);
  for (const session of recent.slice(0, 4)) {
    const item = element('li');
    item.append(action(sessionLabel(session), () => client.openSession(session.session_pk),
      false, `session:${session.session_pk}`));
    choices.append(item);
  }
  empty.append(choices);
  return empty;
}

const deliveryLabels = {
  delivered: ['Delivered', 'ready'],
  load_requested: ['Load requested', ''],
  recommended: ['Recommended', ''],
  stale: ['Stale', 'warn'],
  discovered: ['Discovered', ''],
  eligible: ['Eligible', ''],
  unknown: ['Unknown', ''],
};

const summaryCountFields = ['delivered', 'load_requested', 'recommended', 'stale', 'unknown'];

function deliveryPill(state) {
  const [label, tone] = deliveryLabels[state] ?? [state ?? 'Unknown', ''];
  return pill(label, tone);
}

function sessionSummary(session) {
  const summary = element('div', undefined, 'session-summary');
  const deliveries = element('div', undefined, 'delivery-counts');
  for (const field of summaryCountFields) {
    const [label, tone] = deliveryLabels[field];
    const count = session.counts?.[field];
    if (count != null) deliveries.append(pill(`${label} ${formatCompactCount(count)}`, count > 0 ? tone : ''));
  }
  summary.append(
    pill(session.active_phase ?? 'Phase unavailable'),
    element('p', `Est. net tokens saved ${formatCompactCount(session.net_tokens_saved_est)}`, 'session-savings'),
    deliveries,
  );
  return summary;
}

function score(value, label, skill) {
  if (value == null) return '-';
  const percent = value / 100;
  const bar = element('progress');
  bar.max = 100;
  bar.value = percent;
  bar.setAttribute('aria-label', `${label} for ${skill}`);
  const result = element('span', undefined, 'score');
  result.append(element('span', `${displayNumber(percent)}%`), bar);
  return result;
}

function abstainedSection(rows) {
  if (!rows.length) return null;
  const details = element('details', undefined, 'abstained-details');
  details.dataset.disclosure = 'session-abstained';
  const summary = element('summary', `Abstained / inactive (${rows.length})`);
  summary.dataset.focusKey = 'session-abstained';
  const columns = [
    ['Skill', 'skill_id'], ['Scope', 'scope_root_id'],
    ['Delivery', row => deliveryPill(row.delivery_state)],
    ['Score', row => row.last_probability_bps == null ? '-' : `${displayNumber(row.last_probability_bps / 100)}%`],
    ['Routing reason', 'last_reason'],
  ];
  details.append(summary, table('Abstained or inactive skills', columns, rows));
  return details;
}

function sessionActivity(session) {
  const activity = element('div');
  const summary = element('div', undefined, 'panel-body');
  summary.append(sessionSummary(session));
  const { primary, abstained } = partitionSessionSkills(session.skills);
  const columns = [
    ['Skill', 'skill_id'], ['Scope', 'scope_root_id'],
    ['Delivery', row => deliveryPill(row.delivery_state)],
    ['Delivered via', 'delivered_via'],
    ['Score', row => score(row.last_probability_bps, 'Score', row.skill_id)],
    ['Smoothed score', row => score(row.ema_probability_bps, 'Smoothed score', row.skill_id)],
    ['Routing reason', 'last_reason'],
  ];
  const rows = primary.length
    ? table('Session skills', columns, primary)
    : emptyState(
        abstained.length ? 'No active or recommended skills' : 'No tracked skills',
        abstained.length
          ? 'All tracked skills in this session are abstained or inactive. Expand the table below to inspect them.'
          : 'Routing decisions will appear here when this session evaluates skills.',
      );
  activity.append(summary, rows);
  const collapsed = abstainedSection(abstained);
  if (collapsed) activity.append(collapsed);
  return activity;
}

function activityContent(state, client) {
  if (state.session) return sessionActivity(state.session);
  const sessions = scopedSessions(state);
  if (state.loading && !sessions.length) {
    return emptyState('Loading sessions', 'Reading activity from the local session store.');
  }
  return sessionPicker(sessions, client);
}

function tierTone(tier) {
  if (tier === 'required') return 'ready';
  if (tier === 'optional') return 'issue';
  return '';
}

function probeResults(probe) {
  const meta = element('div', undefined, 'probe-meta');
  meta.append(
    pill(`Ranker: ${probe.ranker}`),
    pill(`Mode: ${probe.method}`),
    pill(formatDurationMs(probe.latency_ms)),
  );
  if (probe.degraded_reason) meta.append(pill(`Degraded: ${probe.degraded_reason}`, 'issue'));
  const columns = [
    ['Skill', 'skill_id'], ['Tier', row => pill(row.tier, tierTone(row.tier))],
    ['Score', row => score(row.score_bps, 'Score', row.skill_id)], ['Description', 'description'],
  ];
  const body = probe.results?.length
    ? table('Scoring probe results', columns, probe.results)
    : emptyState('No matching skills', 'Try a prompt naming a task or domain from your indexed library.');
  const box = element('div');
  box.append(meta, body);
  return box;
}

function routingProbe(state, client) {
  const body = element('div', undefined, 'panel-body');
  const form = element('form', undefined, 'probe-form');
  const input = element('input');
  input.type = 'search';
  input.placeholder = 'Enter a prompt to test live SystemOne skill scoring…';
  input.setAttribute('aria-label', 'Test prompt');
  input.value = state.probeQuery ?? '';
  input.dataset.focusKey = 'probe-input';
  const submit = element('button', state.probing ? 'Scoring…' : 'Score prompt', 'primary');
  submit.type = 'submit';
  submit.disabled = !!state.probing;
  submit.dataset.focusKey = 'probe-submit';
  form.append(input, submit);
  form.addEventListener('submit', event => {
    event.preventDefault();
    client.testPrompt(input.value);
  });
  body.append(form);
  if (state.probeError) body.append(element('p', state.probeError, 'muted'));
  if (state.probeResult) body.append(probeResults(state.probeResult));
  return panel('Test skill routing', body);
}

export function overview(state, client) {
  return [
    metrics(state, client),
    routingProbe(state, client),
    panel('Session activity', activityContent(state, client)),
    liveEvents(state),
  ];
}
