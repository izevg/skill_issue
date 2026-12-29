'use strict';

const { spawn } = require('node:child_process');
const { randomBytes, randomUUID } = require('node:crypto');
const { readFile } = require('node:fs/promises');
const { isAbsolute } = require('node:path');
const { createInterface } = require('node:readline');
const { setTimeout: delay } = require('node:timers/promises');

const VIEW = 'skill-issue.dashboard';
const API = '/api/v1';
const MAX_RESPONSE = 2 * 1024 * 1024;
const isObject = value => value !== null && typeof value === 'object' && !Array.isArray(value);

function validateProxyRequest(method, path, body) {
  const route = /^\/api\/(?:[A-Za-z0-9_.~:-]+\/)*[A-Za-z0-9_.~:-]+$/;
  const safePath = typeof path === 'string' && path.length <= 2048 && !/\s/.test(path) &&
    route.test(path) && !path.split('/').some(part => part === '.' || part === '..');
  const acceptedBody = { GET: body === undefined, POST: body === undefined || isObject(body) };
  return safePath && acceptedBody[method] === true;
}

async function requestApi(connection, path, options = {}) {
  if (!connection) throw Object.assign(new Error('skill-issue UI is unavailable.'), { status: 503 });
  const authority = '127.0.0.1:' + connection.port;
  const headers = new Headers({ Host: authority, Authorization: 'Bearer ' + connection.token, ...options.headers });
  const response = await fetch('http://' + authority + path, { ...options, headers, redirect: 'error' });
  if (!response.ok) throw Object.assign(new Error('skill-issue API returned HTTP ' + response.status + '.'), { status: response.status });
  return response;
}

async function readJson(connection, path, body) {
  const options = body && {
    method: 'POST', body: JSON.stringify(body),
    headers: { 'Idempotency-Key': randomUUID(), 'Content-Type': 'application/json' },
  };
  const response = await requestApi(connection, path, { signal: AbortSignal.timeout(8000), ...options });
  const chunks = [];
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.length;
    if (size > MAX_RESPONSE) throw new Error('skill-issue returned too much data.');
    chunks.push(chunk);
  }
  const data = JSON.parse(Buffer.concat(chunks).toString('utf8'));
  if (data?.schema_version !== '1') throw new Error('Unsupported skill-issue JSON schema version.');
  return { status: response.status, data };
}

async function proxy(connection, { path, method, body }) {
  if (!validateProxyRequest(method, path, body)) return { status: 400, error: 'Invalid skill-issue API request.' };
  return readJson(connection, path, method === 'POST' ? body ?? {} : undefined)
    .catch(error => ({ status: error.status ?? 502, error: error.message }));
}

const get = async (connection, path) => (await readJson(connection, API + path)).data;

async function consumeFeed(connection, cursor, signal, update) {
  const headers = { Accept: 'text/event-stream' };
  if (cursor !== undefined) headers['Last-Event-ID'] = cursor;
  const response = await requestApi(connection, API + '/events/stream', { headers, signal });
  if (!response.headers.get('content-type')?.startsWith('text/event-stream')) throw new Error('Invalid skill-issue event stream.');
  let pending = '';
  for await (const chunk of response.body.pipeThrough(new TextDecoderStream())) {
    const frames = (pending + chunk).split(/\r?\n\r?\n/);
    pending = frames.pop();
    if (pending.length > MAX_RESPONSE) throw new Error('skill-issue event frame is too large.');
    if (frames.some(frame => /^event: *resync_required\r?$/m.test(frame))) return true;
    const ids = frames.flatMap(frame => [...frame.matchAll(/^id: *(\d+)\r?$/gm)].map(match => match[1]));
    if (ids.length) await update(ids.at(-1));
  }
  return false;
}

async function followFeed(connection, signal, publish) {
  let cursor;
  const update = (id, snapshot) => { cursor = id; return publish(snapshot); };
  while (!signal.aborted) {
    try {
      if (await consumeFeed(connection, cursor, signal, update)) {
        const snapshot = await get(connection, '/snapshot');
        const watermark = snapshot.snapshot_event_seq;
        if (!Number.isSafeInteger(watermark) || watermark < 0) throw new Error('Invalid skill-issue snapshot cursor.');
        await update(String(watermark), snapshot);
      }
    } catch (error) {
      if (!signal.aborted) await publish(undefined, error);
    }
    if (!signal.aborted) await delay(500, undefined, { signal });
  }
}

async function readyConnection(line, pid) {
  const ready = JSON.parse(line);
  const port = Number(/^http:\/\/127\.0\.0\.1:([1-9][0-9]{0,4})$/.exec(ready.url)?.[1]);
  if (ready.schema_version !== '1' || ready.pid !== pid || !isAbsolute(ready.token_file) || !(port <= 65535))
    throw new Error('Invalid skill-issue UI ready message.');
  const file = JSON.parse(await readFile(ready.token_file, 'utf8'));
  if (file.pid !== pid || file.url !== ready.url || typeof file.token !== 'string' ||
      !/^[A-Za-z0-9_~+/=-]{32,512}$/.test(file.token)) throw new Error('skill-issue UI capability does not match this process.');
  return { port, token: file.token };
}

function startServer(binary, cwd, changed) {
  const child = spawn(binary, ['ui', '--port', '0', '--json-ready'], {
    cwd, stdio: ['ignore', 'pipe', 'ignore'], shell: false, windowsHide: true,
  });
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  const server = { stop, stopped: false };
  const timer = setTimeout(() => fail('skill-issue UI startup timed out.'), 8000);
  function stop() {
    Object.assign(server, { stopped: true, connection: undefined });
    clearTimeout(timer);
    lines.close();
    child.kill();
  }
  function fail(error) {
    if (server.stopped) return;
    server.error = error;
    stop();
    changed();
  }
  lines.once('line', line => readyConnection(line, child.pid).then(connection => {
    if (server.stopped) return;
    clearTimeout(timer);
    server.connection = connection;
    changed();
  }).catch(error => fail(error.message)));
  child.once('error', error => fail(error.message));
  child.once('close', code => fail('skill-issue UI exited (' + (code ?? 'signal') + ').'));
  return server;
}

function workspaceServers(workspace, changed) {
  const servers = new Map();
  function sync(restart = false) {
    const folders = workspace.isTrusted
      ? (workspace.workspaceFolders ?? []).filter(folder => ['file', 'vscode-remote'].includes(folder.uri.scheme)) : [];
    const paths = new Set(folders.map(folder => folder.uri.fsPath));
    for (const [path, server] of servers) {
      if (paths.has(path) && !(restart && server.stopped)) continue;
      server.stop();
      servers.delete(path);
    }
    if ([...servers.values()].some(server => !server.stopped && !server.connection)) return;
    const next = folders.find(folder => !servers.has(folder.uri.fsPath));
    if (!next) return;
    const path = next.uri.fsPath;
    const binary = workspace.getConfiguration('skill-issue', next.uri).get('binary', 'skill-issue');
    servers.set(path, startServer(binary, path, () => { sync(); changed(); }));
  }
  return { sync, lookup: path => servers.get(path), stop: () => servers.forEach(server => server.stop()) };
}

function doctorResult(status, { probe = {}, error = {} } = {}) {
  if (status === 'needs_confirmation') return { level: 'warning', text: 'Doctor needs confirmation.' };
  if (status === 'failed') return { level: 'error', text: error.message ?? 'Doctor failed.' };
  if (status !== 'succeeded' || typeof probe.status !== 'string') throw new Error('Invalid skill-issue Doctor operation result.');
  const detail = probe.reason ?? probe.mode;
  const outcome = [probe.status, detail && '(' + detail + ')'].filter(Boolean).join(' ');
  return { level: probe.status === 'ok' ? 'info' : 'warning', text: 'Doctor probe: ' + outcome + '.' };
}

async function runDoctor(connection, signal) {
  try {
    const { data } = await readJson(connection, API + '/doctor/run', { probe_scorer: true });
    if (typeof data.operation_id !== 'string' || !/^[A-Za-z0-9_-]+$/.test(data.operation_id))
      throw new Error('Invalid skill-issue Doctor operation identifier.');
    for (const deadline = Date.now() + 30_000; Date.now() < deadline;) {
      signal?.throwIfAborted();
      const operation = await get(connection, '/operations/' + data.operation_id);
      if (!['queued', 'running'].includes(operation.status)) return doctorResult(operation.status, operation.result ?? {});
      await delay(250, undefined, { signal });
    }
    throw new Error('Doctor operation timed out.');
  } catch (error) {
    return { level: 'error', text: error.message };
  }
}

function sessionKey(row) {
  const valid = value => typeof value === 'string' && value.trim().length > 0;
  const child = row?.child_id_opt ?? null;
  if (!valid(row?.harness_id) || !valid(row?.host_session_id) || (child !== null && !valid(child))) return '';
  return JSON.stringify([row.harness_id, row.host_session_id, child]);
}

function resolveSessionSelection(sessions, key) {
  const [row, duplicate] = key ? sessions.filter(item => sessionKey(item) === key) : [];
  return row && !duplicate && typeof row.session_pk === 'string' && /^[A-Za-z0-9_~.-]+$/.test(row.session_pk) &&
    !['.', '..'].includes(row.session_pk) && Number.isSafeInteger(row.context_generation) &&
    row.context_generation >= 0 ? row : null;
}

function dashboardViews(state, add, button, api, doctor, showMessage) {
  const percent = value => Number.isFinite(value) ? value / 100 + '%' : 'unknown';
  function overview(session) {
    add('p', 'Scorer circuit: ' + (state.health.circuit_breaker ?? 'unknown') + ' · Pin: ' + (state.health.model_pin ?? 'unknown'));
    const keys = ['net_tokens_saved_est', 'static_baseline_est', 'runtime_recommendations_est', 'loaded_skills_est', 'scorer_tokens_est'];
    const names = ['saved', 'baseline', 'recommendations', 'loads', 'scorer'];
    add('p', 'Estimated tokens: ' + keys.map((key, i) => (state.metrics[key] ?? 'unknown') + ' ' + names[i]).join(' · '));
    for (const skill of session?.skills ?? []) {
      add('h3', skill.skill_id + ' · ' + skill.delivery_state);
      const scores = 'Relevance ' + percent(skill.last_probability_bps) + ' · Coherence ' + percent(skill.ema_probability_bps);
      add('p', (skill.last_reason ?? 'Routing reason unavailable') + ' · ' + scores);
    }
  }
  function controls(skill, session) {
    const path = [skill.scope_root_id, skill.skill_id].map(encodeURIComponent).join('/').replaceAll('%3A', ':');
    button('Load preview', async () => {
      const result = await api('skills/' + path + '/preview');
      if (result.read_only !== true || typeof result.content !== 'string') throw new Error('Read-only preview unavailable.');
      showMessage(result.content);
    }, !session);
    const bound = session?.skills.find(row => row.scope_root_id === skill.scope_root_id && row.skill_id === skill.skill_id);
    for (const [action, field, label] of [['pin', 'pinned', 'Pin'], ['mute', 'muted', 'Mute']]) {
      const enabled = bound?.[field] !== true;
      button(enabled ? label : 'Un' + label.toLowerCase(), () => api('sessions/' + session.session_pk + '/skills/' + path + '/' + action,
        { [field]: enabled, expected_generation: session.context_generation }), !session);
    }
  }
  return {
    Overview: overview,
    Library: session => {
      add('p', '~/.agents: ' + (state.health.indexed_skills ?? 'unknown') + ' indexed · ' + (state.health.issue_count ?? 'unknown') + ' issues');
      for (const skill of state.library) {
        add('h3', skill.name ?? skill.skill_id);
        add('p', skill.description ?? '');
        for (const issue of skill.validation_issues ?? []) add('p', issue.message ?? String(issue));
        controls(skill, session);
      }
    },
    Worktrees() {
      const projects = new Set(state.sessions.filter(row => row.worktree_path === state.root).map(row => row.project_key));
      const rows = state.sessions.filter(row => row.worktree_path === state.root || projects.has(row.project_key));
      new Set(rows.map(row => row.worktree_path)).forEach(path =>
        add('p', path + ': ' + rows.filter(row => row.worktree_path === path).length + ' sessions'));
      if (!rows.length) add('p', 'No worktree sessions reported.');
    },
    'Setup & Config': () => {
      add('p', 'Set skill-issue.binary to the executable on this workspace host. Hookah can run alongside skill-issue.');
      button('Run Doctor', doctor, !state.root);
    },
  };
}

function dashboardScript() {
  const vscode = acquireVsCodeApi();
  const element = id => document.getElementById(id);
  const select = element('session'), tabs = element('tabs'), content = element('content'), message = element('message');
  const pending = new Map();
  const state = { root: '', sessions: [], library: [], health: {}, metrics: {} };
  const scoped = () => state.sessions.filter(row => row.worktree_path === state.root);
  let tab = 'Overview';
  let id = 0;
  function ask(request) {
    return new Promise((resolve, reject) => {
      pending.set(++id, { resolve, reject });
      vscode.postMessage({ ...request, id });
    });
  }
  const api = (path, body) => ask({ type: 'api', path: '/api/v1/' + path, method: body ? 'POST' : 'GET', body });
  function add(tag, text, parent = content) {
    const node = document.createElement(tag);
    node.textContent = text;
    parent.append(node);
    return node;
  }
  function button(label, action, disabled = false, parent = content) {
    const node = add('button', label, parent);
    node.disabled = disabled;
    node.onclick = async () => {
      node.disabled = true;
      try { await action(); } catch (error) { message.textContent = error.message; }
      finally { node.disabled = disabled; }
    };
  }
  const views = dashboardViews(state, add, button, api, async () => {
    message.textContent = 'Running Doctor…';
    message.textContent = (await ask({ type: 'doctor' })).text;
  }, text => { message.textContent = text; });
  function render() {
    const session = resolveSessionSelection(scoped(), select.value);
    content.replaceChildren();
    for (const item of tabs.children) item.setAttribute('aria-pressed', String(item.textContent === tab));
    views[tab](session);
    vscode.postMessage({ type: 'status', delivery: session?.counts?.delivered ?? 0,
      total: session?.skills.length ?? 0, savings: session?.net_tokens_saved_est });
  }
  function update(data) {
    const key = select.value;
    Object.assign(state, data);
    const sessions = scoped();
    const options = sessions.filter(row => resolveSessionSelection(sessions, sessionKey(row))).map(row =>
      new Option([row.harness_id, row.host_session_id, row.child_id_opt].filter(Boolean).join(' / '), sessionKey(row)));
    select.replaceChildren(new Option('Select a session', ''), ...options);
    select.value = resolveSessionSelection(sessions, key) ? key : '';
    render();
  }
  const handlers = {
    dashboard: update, feedError: data => { message.textContent = data.error; },
    reply({ id, error, data }) {
      const task = pending.get(id);
      pending.delete(id);
      if (error) task?.reject(new Error(error));
      else task?.resolve(data);
    },
  };
  window.addEventListener('message', ({ data }) => handlers[data.type]?.(data));
  select.onchange = render;
  Object.keys(views).forEach(name => button(name, async () => { tab = name; render(); }, false, tabs));
  button('Refresh', async () => vscode.postMessage({ type: 'refresh' }), false, element('actions'));
  vscode.postMessage({ type: 'ready' });
}

function buildWebviewHtml(nonce) {
  if (typeof nonce !== 'string' || !/^[A-Za-z0-9_-]+$/.test(nonce)) throw new Error('Invalid webview nonce.');
  const functions = [sessionKey, resolveSessionSelection, dashboardViews].join('\n');
  return '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>skill-issue Dashboard</title>' +
    '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; connect-src \'none\'; style-src \'unsafe-inline\'; script-src \'nonce-' + nonce + '\'">' +
    '<style>body { padding: .65rem; color: var(--vscode-foreground); font-family: var(--vscode-font-family); }' +
    'nav, #actions { display: flex; flex-wrap: wrap; gap: .4rem; margin-block: .65rem; }' +
    'select { max-width: 100%; } button, select { font: inherit; padding: .3rem .5rem; }' +
    'button[aria-pressed=true] { border-color: var(--vscode-focusBorder); }' +
    'pre { white-space: pre-wrap; overflow-wrap: anywhere; }</style></head><body>' +
    '<label for="session">Session</label> <select id="session"><option>Select a session</option></select>' +
    '<nav id="tabs" aria-label="Dashboard views"></nav><div id="actions"></div><main id="content"></main>' +
    '<pre id="message" role="status"></pre><script nonce="' + nonce + '">' +
    functions + '\n(' + dashboardScript + ')();</script></body></html>';
}

function dashboardView(path, webview, lookup, status) {
  const lifetime = new AbortController();
  let feed;
  let connection;
  let revision = 0;
  let ready = false;
  const post = data => !lifetime.signal.aborted && webview.postMessage(data);
  function refresh(snapshot) {
    const current = ++revision;
    const reads = [snapshot ?? get(connection, '/snapshot'), get(connection, '/health'), get(connection, '/skills')];
    return Promise.all(reads).then(([data, health, library]) => current === revision &&
      post({ type: 'dashboard', root: path, ...data, health, library: library.skills }), error => current === revision && report(error));
  }
  const report = error => post({ type: 'feedError', error: error.message });
  function connect() {
    if (!ready) return;
    const { connection: next, error } = lookup(path) ?? {};
    if (connection && connection === next) return;
    feed?.abort();
    revision += 1;
    connection = next;
    feed = connection ? new AbortController() : undefined;
    if (!feed) return error && report(new Error(error));
    const { signal } = feed;
    followFeed(connection, signal, (snapshot, error) => !signal.aborted && (error ? report(error) : refresh(snapshot))).catch(error => {
      if (!signal.aborted) console.error(error.message);
    });
  }
  const replyTo = async ({ id }, response) => post({ type: 'reply', id, ...await response });
  const handlers = {
    ready: () => { if (ready && connection) return refresh(); ready = true; return connect(); },
    refresh: () => refresh(),
    status({ delivery, total, savings }) {
      const saved = Number.isFinite(savings) ? savings : '—';
      status.text = 'skill-issue · ' + Number(delivery) + '/' + Number(total) + ' delivered · ' + saved + ' tokens';
    },
    doctor: message => replyTo(message, runDoctor(lookup(path)?.connection, lifetime.signal).then(data => ({ data }))),
    api: message => replyTo(message, proxy(lookup(path)?.connection, message)),
  };
  const listener = webview.onDidReceiveMessage(message => {
    if (isObject(message) && Object.hasOwn(handlers, message.type)) return handlers[message.type](message);
  });
  webview.html = buildWebviewHtml(randomBytes(24).toString('base64url'));
  return { path, connect, refresh, dispose: () => { lifetime.abort(); feed?.abort(); listener.dispose(); } };
}

let disposeServers;
function activate(context) {
  const { workspace, window, commands, StatusBarAlignment } = require('vscode');
  const status = window.createStatusBarItem(StatusBarAlignment.Left);
  Object.assign(status, { text: 'skill-issue', command: 'skill-issue.openDashboard' });
  status.show();
  let view;
  let binding;
  const servers = workspaceServers(workspace, () => binding?.connect());
  function root() {
    const active = window.activeTextEditor?.document.uri;
    return ((active && workspace.getWorkspaceFolder(active)) ?? workspace.workspaceFolders?.[0])?.uri.fsPath ?? '';
  }
  function render() {
    const path = root();
    if (!view || binding?.path === path) return;
    binding?.dispose();
    status.text = 'skill-issue';
    binding = dashboardView(path, view.webview, servers.lookup, status);
  }
  const refresh = () => { servers.sync(true); return binding?.refresh(); };
  disposeServers = () => { binding?.dispose(); servers.stop(); };
  context.subscriptions.push(status, { dispose: deactivate }, window.registerWebviewViewProvider(VIEW, {
    resolveWebviewView(next) {
      binding?.dispose();
      binding = undefined;
      view = next;
      view.webview.options = { enableScripts: true, localResourceRoots: [] };
      next.onDidDispose(() => { if (view === next) { binding?.dispose(); binding = undefined; view = undefined; } });
      render();
    },
  }), workspace.onDidChangeWorkspaceFolders(() => { servers.sync(); render(); }),
  workspace.onDidGrantWorkspaceTrust(refresh), window.onDidChangeActiveTextEditor(render),
  commands.registerCommand('skill-issue.openDashboard', () => commands.executeCommand(VIEW + '.focus')),
  commands.registerCommand('skill-issue.refresh', refresh),
  commands.registerCommand('skill-issue.doctor', async () => {
    const { level, text } = await runDoctor(servers.lookup(root())?.connection);
    const show = { info: 'showInformationMessage', warning: 'showWarningMessage', error: 'showErrorMessage' };
    return window[show[level]](text);
  }));
  servers.sync();
}
function deactivate() { disposeServers?.(); }
module.exports = { activate, deactivate, validateProxyRequest, buildWebviewHtml, resolveSessionSelection, readyConnection };
