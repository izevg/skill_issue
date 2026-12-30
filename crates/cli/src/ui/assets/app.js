import { element, overview, sessionLabel } from '/dashboard.js';
import { closePanel, connection, frames, initTheme, notify, onPanelEscape, openPanel, renderDetails } from '/views/chrome.js';
import { auditReader, governance } from '/views/governance/audit.js';
import { renderGroupBar, updateFacetOptions } from '/views/governance/facets.js';
import { filterSkills, library } from '/views/library.js';
import { setup, worktrees } from '/views/operations.js';
import { repairPanel } from '/views/repair/keywords.js';

const bootstrap = new URLSearchParams(location.hash.slice(1)).get('bootstrap');
if (location.hash) history.replaceState(null, '', location.pathname + location.search);

const worktreeSelector = document.querySelector('#worktree');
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
const grouping = document.querySelector('#skill-grouping');
const groupBar = document.querySelector('#group-bar');
const facetSelects = [...libraryTools.querySelectorAll('[data-facet]')];

let bearer;
let page = 'overview';
let feed;
let inspectionRequest;
const state = {
  sessions: [], skills: [], health: {}, metrics: null, events: [], search: '', filter: 'all', worktree: '', probeQuery: '',
  grouping: grouping.value, facets: {},
};
const views = { overview, library, governance, worktrees, setup };
const client = { inspect, toggle, runDoctor, copy, openSession, testPrompt };
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const pathPart = encodeURIComponent;
const audit = auditReader(state, read, show);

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
  renderGroupBar(groupBar, grouping, filterSkills(state), state.grouping, next => {
    state.grouping = next;
    grouping.value = next;
    show();
  });
  const nodes = views[page](state, client);
  if (state.viewTransition) {
    for (const node of nodes) node.classList?.add('view-enter');
    state.viewTransition = false;
  }
  renderDetails(details, nodes);
  state.newEvents = null;
}

function updateSelector(sessions, selected) {
  const paths = [...new Set(sessions.map(session => session.worktree_path).filter(Boolean))].sort();
  const wtOptions = paths.map(path => new Option(path.split('/').slice(-2).join('/') || path, path));
  worktreeSelector.replaceChildren(new Option('All worktrees', ''), ...wtOptions);
  if (state.worktree && !paths.includes(state.worktree)) state.worktree = '';
  worktreeSelector.value = state.worktree;
  const visible = state.worktree ? sessions.filter(item => item.worktree_path === state.worktree) : sessions;
  const options = visible.map(session => new Option(sessionLabel(session), session.session_pk));
  selector.replaceChildren(new Option('Select a session', ''), ...options);
  selector.value = options.some(option => option.value === selected) ? selected : '';
}

function projectQuery(session = state.session) {
  const project = session?.project_key ?? state.worktree;
  return new URLSearchParams(project ? { project_key: project } : {});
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

function renderCatalog(projection) {
  Object.assign(state, projection, { loading: false, loadError: '' });
  updateSelector(state.sessions, state.session?.session_pk ?? '');
  updateFacetOptions(facetSelects, state.skills);
  show();
  if (page === 'governance') audit.refresh();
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
  renderCatalog({
    sessions: recent?.sessions ?? snapshot.sessions,
    session, health, metrics: snapshot.metrics ?? null, skills,
  });
  return String(snapshot.snapshot_event_seq);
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
      state.loadError = error.message;
      show();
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
  audit.cancel();
  clearInspection();
  state.loading = true;
  state.loadError = '';
  state.session = null;
  state.skills = [];
  state.events = [];
  state.audit = null;
  state.auditError = '';
  show();
  if (page === 'governance') audit.refresh();
  feed = new AbortController();
  synchronize(selector.value, feed.signal);
}

function skillPath(skill) {
  return [skill.scope_root_id, skill.skill_id].map(pathPart).join('/');
}

function inspectionText(text) {
  const content = element('pre', text);
  content.tabIndex = 0;
  return content;
}

async function testPrompt(rawQuery) {
  const query = rawQuery.trim();
  state.probeQuery = rawQuery;
  if (!query || state.probing) return;
  state.probing = true;
  state.probeError = '';
  show();
  try {
    state.probeResult = await read('skills/lookup', {
      body: { query, project_key: state.session?.project_key, offline: false, limit: 8 },
    });
  } catch (error) {
    state.probeError = error.message;
  } finally {
    state.probing = false;
    show();
  }
}

async function inspect(kind, skill, trigger) {
  inspectionRequest?.abort();
  inspectionRequest = new AbortController();
  const { signal } = inspectionRequest;
  if (kind === 'repair') {
    const controls = repairPanel(skill, { read, completed, signal,
      refresh: () => refresh(selector.value, feed.signal) });
    openPanel('Repair plan', controls, trigger, clearInspection);
    return;
  }
  try {
    const preview = await read(`skills/${skillPath(skill)}/preview?${projectQuery()}`, { signal });
    signal.throwIfAborted();
    openPanel(preview.skill_id, [inspectionText(preview.content)], trigger, clearInspection);
  } catch (error) {
    if (!signal.aborted) {
      openPanel('Inspection unavailable', [element('p', error.message)], trigger, clearInspection);
      notify(error.message);
    }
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

async function connectBrowser(capability, { manual = false } = {}) {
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
  if (manual) title.focus();
  subscribe();
  setupInfo();
}

function activate(tab) {
  if (tab.dataset.page === page) return;
  clearInspection();
  audit.cancel();
  notify('');
  page = tab.dataset.page;
  state.viewTransition = true;
  title.textContent = tab.textContent;
  for (const item of tabs) item.removeAttribute('aria-current');
  tab.setAttribute('aria-current', 'page');
  libraryTools.hidden = page !== 'library';
  show();
  if (page === 'governance') audit.refresh();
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
search.addEventListener('input', () => { state.search = search.value; show(); });
grouping.addEventListener('change', () => { state.grouping = grouping.value; show(); });
for (const select of facetSelects) {
  select.addEventListener('change', () => { state.facets[select.dataset.facet] = select.value; show(); });
}
worktreeSelector.addEventListener('change', () => {
  state.worktree = worktreeSelector.value;
  updateSelector(state.sessions, selector.value);
  subscribe();
});
selector.addEventListener('change', subscribe);
handoff.addEventListener('submit', event => { event.preventDefault(); connectBrowser(input.value.trim(), { manual: true }); });
if (bootstrap) connectBrowser(bootstrap);
else welcome.hidden = false;
