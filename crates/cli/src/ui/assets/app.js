const bootstrap = new URLSearchParams(location.hash.slice(1)).get('bootstrap');
if (location.hash) history.replaceState(null, '', location.pathname + location.search);

const { element, render } = await import('/dashboard.js');
const status = document.querySelector('#status');
const selector = document.querySelector('#session');
const details = document.querySelector('#details');
const inspection = document.querySelector('#inspection');
const feedback = document.querySelector('#feedback');
const handoff = document.querySelector('#handoff');
const input = document.querySelector('#capability');
const connect = handoff.querySelector('button');
const tabs = [...document.querySelectorAll('nav button')];

let bearer;
let page = 'overview';
let feed;
let inspectionRequest;
const state = { sessions: [], skills: [], health: {}, events: [] };
const client = { inspect, toggle, runDoctor, copy };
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
  details.replaceChildren(...render(page, state, client));
}

function updateSelector(sessions, selected) {
  const options = sessions.map(session => {
    const tuple = [session.harness_id, session.host_session_id, session.child_id_opt].filter(Boolean);
    return new Option(tuple.join(' / '), session.session_pk);
  });
  selector.replaceChildren(new Option('Select a session', ''), ...options);
  if (options.some(option => option.value === selected)) selector.value = selected;
}

function projectQuery() {
  return new URLSearchParams(state.session ? { project_key: state.session.project_key } : {});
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
  state.sessions = recent?.sessions ?? snapshot.sessions;
  state.session = selected ? snapshot.sessions[0] : null;
  state.health = health;
  updateSelector(state.sessions, state.session?.session_pk ?? '');
  if (selected && !state.session) {
    subscribe();
    signal.throwIfAborted();
  }
  state.skills = await catalog(projectQuery(), signal);
  signal.throwIfAborted();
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
      status.textContent = 'Connected';
      await follow(selected, cursor, signal);
    } catch (error) {
      if (signal.aborted) return;
      status.textContent = 'Reconnecting';
      feedback.textContent = error.message;
    }
    await pause(500);
  }
}

function clearInspection() {
  inspectionRequest?.abort();
  inspection.replaceChildren();
}

function subscribe() {
  feed?.abort();
  clearInspection();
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

function repairView(plan) {
  if (!plan.target) return [element('p', 'No repair needed.')];
  const { target } = plan;
  return [
    element('h2', 'Repair plan'),
    element('p', `${target.scope_root_id} / ${target.skill_id} · ${target.canonical_path}`),
    element('p', `Plan ID: ${plan.plan_id}`),
    element('p', `Pre-image: ${plan.pre_image_sha256} · Post-image: ${plan.post_image_sha256}`),
    element('pre', plan.frontmatter_diff),
  ];
}

async function inspect(kind, skill) {
  clearInspection();
  inspectionRequest = new AbortController();
  const { signal } = inspectionRequest;
  try {
    if (kind === 'preview') {
      const preview = await read(`skills/${skillPath(skill)}/preview?${projectQuery()}`, { signal });
      signal.throwIfAborted();
      inspection.replaceChildren(element('h2', preview.skill_id), element('pre', preview.content));
    } else {
      const plan = await read('library/repair/plan', {
        signal, body: { scope_root_id: skill.scope_root_id, skill_id: skill.skill_id },
      });
      signal.throwIfAborted();
      inspection.replaceChildren(...repairView(plan));
    }
  } catch (error) {
    if (!signal.aborted) feedback.textContent = error.message;
  }
}

async function toggle(session, skill, action, value) {
  if (session.session_pk !== selector.value) return;
  const field = action === 'pin' ? 'pinned' : 'muted';
  try {
    const path = `sessions/${pathPart(session.session_pk)}/skills/${skillPath(skill)}/${action}`;
    await read(path, { body: { [field]: value, expected_generation: session.context_generation } });
    feedback.textContent = `${skill.skill_id} · ${value ? field : action === 'pin' ? 'unpinned' : 'unmuted'}`;
  } catch (error) {
    feedback.textContent = error.message;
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
    feedback.textContent = error.message;
  } finally {
    state.runningDoctor = false;
    show();
  }
}

function doctorResult(operation) {
  if (operation.status === 'succeeded') {
    state.doctor = operation.result;
    feedback.textContent = 'Doctor completed';
  } else {
    const error = operation.result?.error;
    state.doctor = error?.details?.report ?? state.doctor;
    feedback.textContent = error?.message ?? 'Doctor did not complete';
  }
}

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    feedback.textContent = 'Copied t3.json';
  } catch (error) {
    feedback.textContent = `Clipboard unavailable. Select and copy the snippet. ${error.message}`;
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
    feedback.textContent = error.message;
  }
}

async function connectBrowser(capability) {
  if (connect.disabled || bearer) return;
  connect.disabled = true;
  input.value = '';
  status.textContent = 'Connecting';
  try {
    const response = await fetch('/bootstrap', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ capability }),
    });
    if (!response.ok) throw new Error('Invalid or expired capability. Use the current launch output.');
    bearer = (await response.json()).token;
  } catch (error) {
    status.textContent = error.message;
    handoff.hidden = false;
    return;
  } finally {
    connect.disabled = false;
  }
  handoff.hidden = true;
  document.querySelector('nav').hidden = false;
  document.querySelector('#dashboard').hidden = false;
  subscribe();
  setupInfo();
}

for (const tab of tabs) {
  tab.addEventListener('click', () => {
    page = tab.dataset.page;
    for (const item of tabs) item.removeAttribute('aria-current');
    tab.setAttribute('aria-current', 'page');
    clearInspection();
    show();
  });
}
selector.addEventListener('change', subscribe);
handoff.addEventListener('submit', event => {
  event.preventDefault();
  connectBrowser(input.value.trim());
});
if (bootstrap) {
  connectBrowser(bootstrap);
} else {
  handoff.hidden = false;
}
