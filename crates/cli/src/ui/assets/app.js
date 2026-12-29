'use strict';

const status = document.querySelector('#status');
const selector = document.querySelector('#session');
const details = document.querySelector('#details');
const tabs = [...document.querySelectorAll('nav button')];
const bootstrap = new URLSearchParams(location.hash.slice(1)).get('bootstrap');
history.replaceState(null, '', location.pathname);

let bearer;
let page = 'overview';
let cursor;
let snapshot;

async function exchange() {
  const response = await fetch('/bootstrap', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ capability: bootstrap }),
  });
  if (!response.ok) throw new Error('Dashboard handoff failed');
  const value = await response.json();
  bearer = value.token;
}

function api(path, headers = {}, signal) {
  return fetch('/api/v1/' + path, {
    headers: { ...headers, Authorization: 'Bearer ' + bearer },
    signal,
  });
}

async function read(path) {
  const response = await api(path);
  if (!response.ok) throw new Error('Dashboard request failed');
  return response.json();
}

function table(columns, records) {
  const element = document.createElement('table');
  const header = element.createTHead().insertRow();
  for (const [label] of columns) {
    const cell = document.createElement('th');
    cell.scope = 'col';
    cell.textContent = label;
    header.append(cell);
  }
  const body = element.createTBody();
  for (const item of records) {
    const row = body.insertRow();
    for (const [, key] of columns) row.insertCell().textContent = item[key] ?? '—';
  }
  return element;
}

async function render() {
  const selected = selector.value;
  const next = page;
  const views = {
    overview: async () => selected
      ? table([['Skill', 'skill_id'], ['Delivery', 'delivery_state'], ['Confidence (bps)', 'ema_probability_bps']],
        snapshot.sessions.find(session => session.session_pk === selected)?.skills ?? [])
      : table([['Version', 'version'], ['Skills', 'indexed_skills'], ['Issues', 'issue_count'], ['Circuit breaker', 'circuit_breaker']],
        [await read('health')]),
    library: async () => table([['Skill', 'name'], ['Scope', 'scope_root_id'], ['Description', 'description']],
      (await read('skills')).skills),
    worktrees: async () => table([['Harness', 'harness_id'], ['Session', 'host_session_id'],
      ['Child', 'child_id_opt'], ['Worktree', 'worktree_path'], ['Generation', 'context_generation']],
      snapshot.sessions),
    setup: async () => {
      const report = document.createElement('pre');
      report.textContent = JSON.stringify(await read('doctor'), null, 2);
      return report;
    },
  };
  const view = await views[next]();
  if (page === next && selector.value === selected) details.replaceChildren(view);
}

async function refresh(replaceCursor) {
  const selected = selector.value;
  snapshot = await read('snapshot');
  selector.replaceChildren(new Option('All sessions', ''));
  for (const session of snapshot.sessions) {
    const parts = [session.harness_id, session.host_session_id, session.child_id_opt].filter(Boolean);
    selector.add(new Option(parts.join(' / '), session.session_pk));
  }
  selector.value = [...selector.options].some(option => option.value === selected) ? selected : '';
  if (replaceCursor) cursor = String(snapshot.snapshot_event_seq);
  await render();
}

async function follow() {
  const controller = new AbortController();
  const response = await api('events/stream', { 'Last-Event-ID': cursor }, controller.signal);
  if (!response.ok || !response.body) throw new Error('Event stream unavailable');
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let buffer = '';
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) return;
      buffer += value;
      let boundary;
      while ((boundary = buffer.indexOf('\n\n')) >= 0) {
        const event = buffer.slice(0, boundary);
        buffer = buffer.slice(boundary + 2);
        if (event.startsWith('event: resync_required\n')) {
          await refresh(true);
          return;
        }
        const id = /^id: (\d+)$/m.exec(event)?.[1];
        if (id) {
          await refresh(false);
          cursor = id;
        }
      }
    }
  } finally {
    controller.abort();
    reader.releaseLock();
  }
}

function renderPage() {
  render().catch(() => { status.textContent = 'Dashboard data unavailable'; });
}

for (const tab of tabs) {
  tab.addEventListener('click', () => {
    page = tab.dataset.page;
    for (const item of tabs) item.removeAttribute('aria-current');
    tab.setAttribute('aria-current', 'page');
    if (bearer) renderPage();
  });
}
selector.addEventListener('change', renderPage);

async function start() {
  if (!bootstrap) {
    document.querySelector('#handoff').hidden = false;
    return;
  }
  await exchange();
  await refresh(true);
  for (;;) {
    try {
      status.textContent = 'Connected';
      await follow();
    } catch {
      status.textContent = 'Reconnecting';
    }
    await new Promise(resolve => setTimeout(resolve, 500));
  }
}

start().catch(() => { status.textContent = 'Launch a new dashboard to reconnect'; });
