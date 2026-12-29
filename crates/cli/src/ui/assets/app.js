import { element, overview, sessionLabel } from '/dashboard.js';
import { closePanel, connection, focusedControl, initTheme, notify, onPanelEscape, openPanel } from '/views/chrome.js';
import { library } from '/views/library.js';
import { setup, worktrees } from '/views/operations.js';

const bootstrap = new URLSearchParams(location.hash.slice(1)).get('bootstrap');
if (location.hash) history.replaceState(null, '', location.pathname + location.search);

const selector = document.querySelector('#session');
const details = document.querySelector('#details');
const dashboard = document.querySelector('#dashboard');
const title = document.querySelector('#view-title');
const welcome = document.querySelector('#welcome');
const handoff = document.querySelector('#handoff');
const handoffError = document.querySelector('#handoff-error');
const input = document.querySelector('#capability');
const connect = handoff.querySelector('button');
const navigation = document.querySelector('.navigation');
const tabs = [...navigation.querySelectorAll('button')];
const libraryTools = document.querySelector('#library-tools');
const search = document.querySelector('#skill-search');
const filters = [...libraryTools.querySelectorAll('button')];

let bearer;
let page = 'overview';
let feed;
let inspectionRequest;
const state = { sessions: [], skills: [], health: {}, events: [], search: '', filter: 'all' };
const views = { overview, library, worktrees, setup };
const client = { inspect, toggle, runDoctor, copy, openSession };
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const pathPart = encodeURIComponent;

function api(path, { body, headers, signal } = {}) {
  const options = {
    headers: { ...headers, Authorization: 'Bearer ' + bearer },
    signal,
    credentials: 'same-origin',
  };
  if (body !== undefined) {
    options.method = 'POST';
    options.headers['Content-Type'] = 'application/json';
    options.headers['Idempotency-Key'] = crypto.randomUUID();
    options.body = JSON.stringify(body);
  }
  return fetch('/api/v1/' + path, options);
}

async function read(path, options) {
  const response = await api(path, options);
  const value = await response.json();
  if (!response.ok) {
    const error = new Error(value.error?.message ?? 'Dashboard request failed');
    error.report = value.error?.details?.report;
    throw error;
  }
  return value;
}

function show() {
  const focusKey = details.contains(document.activeElement) ? document.activeElement.dataset.focusKey : null;
  const expanded = new Set([...details.querySelectorAll('details[open]')].map(item => item.dataset.disclosure));
  const scroll = new Map([...details.querySelectorAll('[data-wide]')].map(frame =>
    [frame.dataset.focusKey, frame.scrollLeft]));
  details.replaceChildren(...views[page](state, client));
  details.querySelectorAll('details[data-disclosure]').forEach(item => {
    item.open = expanded.has(item.dataset.disclosure);
  });
  details.querySelectorAll('[data-wide]').forEach(frame => {
    frame.scrollLeft = scroll.get(frame.dataset.focusKey) ?? 0;
  });
  focusedControl(details, focusKey)?.focus({ preventScroll: true });
  state.newEvents = null;
}

function updateSelector(sessions, selected) {
  const options = sessions.map(session => new Option(sessionLabel(session), session.session_pk));
  selector.replaceChildren(new Option('Select a session', ''), ...options);
  selector.value = options.some(option => option.value === selected) ? selected : '';
}

function projectQuery(session = state.session) {
  return new URLSearchParams(session ? { project_key: session.project_key } : {});
}

async function catalog(query, signal) {
  const issues = new URLSearchParams(query);
  issues.set('issues_only', 'true');
  const [active, diagnosed] = await Promise.all([
    read('skills?' + query, { signal }),
    read('skills?' + issues, { signal }),
  ]);
  const rows = new Map();
  for (const skill of [...diagnosed.skills, ...active.skills]) {
    rows.set(JSON.stringify([skill.scope_root_id, skill.path]), skill);
  }
  return [...rows.values()];
}

async function refresh(selected, signal) {
  const scope = selected ? '?' + new URLSearchParams({ session_pk: selected }) : '';
  const [snapshot, recent, health] = await Promise.all([
    read('snapshot' + scope, { signal }),
    selected ? read('sessions?limit=250', { signal }) : null,
    read('health', { signal }),
  ]);
  signal.throwIfAborted();
  const session = selected ? snapshot.sessions[0] : null;
  if (selected && !session) {
    selector.value = '';
    subscribe();
    signal.throwIfAborted();
  }
  const skills = await catalog(projectQuery(session), signal);
  signal.throwIfAborted();
  state.sessions = recent?.sessions ?? snapshot.sessions;
  state.session = session;
  state.health = health;
  state.skills = skills;
  state.loading = false;
  updateSelector(state.sessions, session?.session_pk ?? '');
  show();
  return String(snapshot.snapshot_event_seq);
}

function frames(chunk) {
  const parts = chunk.split('\n\n');
  const rest = parts.pop();
  return {
    rest,
    events: parts.flatMap(feedEntry),
    resync: parts.some(frame => frame.startsWith('event: resync_required\n')),
  };
}

function feedEntry(frame) {
  const id = /^id: (\d+)$/m.exec(frame)?.[1];
  if (!id) return [];
  const type = /^event: (\w+)$/m.exec(frame)?.[1];
  const body = /^data: (.+)$/m.exec(frame)?.[1];
  const data = JSON.parse(body);
  return [{ id, type, skill: data.skill_id, delivery: data.delivery_state }];
}

async function follow(selected, cursor, signal) {
  const scope = selected ? '?' + new URLSearchParams({ session_pk: selected }) : '';
  const response = await api('events/stream' + scope, {
    signal, headers: { 'Last-Event-ID': cursor },
  });
  if (!response.ok || !response.body) throw new Error('Event stream unavailable');
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let buffer = '';
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return;
      const batch = frames(buffer + value);
      if (batch.resync) return;
      buffer = batch.rest;
      if (batch.events.length) {
        state.events = [...state.events, ...batch.events].slice(-12);
        state.newEvents = new Set(batch.events.map(event => event.id));
        await refresh(selected, signal);
      }
    }
  } finally {
    await reader.cancel();
  }
}

async function synchronize(selected, signal) {
  while (!signal.aborted) {
    try {
      const cursor = await refresh(selected, signal);
      connection('Connected');
      await follow(selected, cursor, signal);
    } catch (error) {
      if (signal.aborted) return;
      notify(error.message);
    }
    if (signal.aborted) return;
    connection('Reconnecting');
    await pause(500);
  }
}

function clearInspection(restoreFocus = false) {
  inspectionRequest?.abort();
  closePanel(restoreFocus);
}

function subscribe() {
  feed?.abort();
  clearInspection();
  state.loading = true;
  state.session = null;
  state.skills = [];
  state.events = [];
  show();
  feed = new AbortController();
  synchronize(selector.value, feed.signal);
}

function skillPath(skill) {
  return [skill.scope_root_id, skill.skill_id].map(pathPart).join('/');
}

function repairContent(plan) {
  if (!plan.target) return [element('p', 'No repair needed.')];
  const { target } = plan;
  return [
    element('p', `${target.scope_root_id} / ${target.skill_id} · ${target.canonical_path}`, 'code'),
    element('p', `Plan ID ${plan.plan_id}`, 'code'),
    element('p', `Pre-image ${plan.pre_image_sha256}`, 'code'),
    element('p', `Post-image ${plan.post_image_sha256}`, 'code'),
    inspectionText(plan.frontmatter_diff),
  ];
}

function inspectionText(text) {
  const content = element('pre', text);
  content.tabIndex = 0;
  return content;
}

async function inspect(kind, skill, trigger) {
  inspectionRequest?.abort();
  inspectionRequest = new AbortController();
  const { signal } = inspectionRequest;
  try {
    if (kind === 'preview') {
      const preview = await read(`skills/${skillPath(skill)}/preview?${projectQuery()}`, { signal });
      signal.throwIfAborted();
      openPanel(preview.skill_id, [inspectionText(preview.content)], trigger, clearInspection);
    } else {
      const plan = await read('library/repair/plan', {
        signal, body: { scope_root_id: skill.scope_root_id, skill_id: skill.skill_id },
      });
      signal.throwIfAborted();
      openPanel('Repair plan', repairContent(plan), trigger, clearInspection);
    }
  } catch (error) {
    if (!signal.aborted) notify(error.message);
  }
}

async function toggle(session, skill, action, value) {
  if (session.session_pk !== selector.value) return;
  const field = action === 'pin' ? 'pinned' : 'muted';
  try {
    const path = `sessions/${pathPart(session.session_pk)}/skills/${skillPath(skill)}/${action}`;
    await read(path, { body: { [field]: value, expected_generation: session.context_generation } });
    const result = value ? field : 'un' + field;
    notify(`${skill.skill_id} · ${result}`);
  } catch (error) {
    notify(error.message);
  }
}

async function completed(id) {
  for (;;) {
    const operation = await read('operations/' + pathPart(id));
    if (operation.status !== 'queued' && operation.status !== 'running') return operation;
    await pause(250);
  }
}

async function runDoctor() {
  if (state.runningDoctor) return;
  state.runningDoctor = true;
  show();
  try {
    const accepted = await read('doctor/run', { body: { probe_scorer: true } });
    const operation = await completed(accepted.operation_id);
    doctorResult(operation);
    state.health = await read('health');
  } catch (error) {
    notify(error.message);
  } finally {
    state.runningDoctor = false;
    show();
  }
}

function doctorResult(operation) {
  if (operation.status === 'succeeded') {
    state.doctor = operation.result;
    notify('Doctor completed');
  } else {
    const error = operation.result?.error;
    state.doctor = error?.details?.report ?? state.doctor;
    notify(error?.message ?? 'Doctor did not complete');
  }
}

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    notify('Copied t3.json');
  } catch (error) {
    notify(`Clipboard unavailable. Select and copy the snippet. ${error.message}`);
  }
}

async function setupInfo() {
  try {
    const [doctor, config] = await Promise.all([
      read('doctor').catch(error => {
        if (error.report) return error.report;
        throw error;
      }),
      read('setup/t3'),
    ]);
    state.doctor ??= doctor;
    state.snippet = config.snippet;
    show();
  } catch (error) {
    notify(error.message);
  }
}

async function connectBrowser(capability) {
  if (connect.disabled || bearer) return;
  connect.disabled = true;
  input.value = '';
  handoffError.textContent = '';
  connection('Connecting');
  try {
    const response = await fetch('/bootstrap', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ capability }),
    });
    if (!response.ok) throw new Error('Invalid or expired capability. Use the current launch output.');
    bearer = (await response.json()).token;
  } catch (error) {
    connection('Connection failed');
    handoffError.textContent = error.message;
    welcome.hidden = false;
    input.focus();
    return;
  } finally {
    connect.disabled = false;
  }
  welcome.hidden = true;
  navigation.hidden = false;
  dashboard.hidden = false;
  title.focus();
  subscribe();
  setupInfo();
}

function activate(tab) {
  if (tab.dataset.page === page) return;
  clearInspection();
  notify('');
  page = tab.dataset.page;
  title.textContent = tab.textContent;
  for (const item of tabs) item.removeAttribute('aria-current');
  tab.setAttribute('aria-current', 'page');
  libraryTools.hidden = page !== 'library';
  show();
}

function openSession(id) {
  activate(tabs[0]);
  selector.value = id;
  subscribe();
  selector.focus();
}

initTheme();
onPanelEscape(clearInspection);
for (const tab of tabs) tab.addEventListener('click', () => activate(tab));
for (const filter of filters) {
  filter.addEventListener('click', () => {
    state.filter = filter.dataset.filter;
    for (const item of filters) item.setAttribute('aria-pressed', String(item === filter));
    show();
  });
}
search.addEventListener('input', () => {
  state.search = search.value;
  show();
});
selector.addEventListener('change', subscribe);
handoff.addEventListener('submit', event => {
  event.preventDefault();
  connectBrowser(input.value.trim());
});
if (bootstrap) {
  connectBrowser(bootstrap);
} else {
  welcome.hidden = false;
}
