'use strict';

const { spawn } = require('node:child_process');
const { randomBytes, randomUUID } = require('node:crypto');
const { readFile } = require('node:fs/promises');
const { request } = require('node:http');
const { isAbsolute } = require('node:path');
const { createInterface } = require('node:readline');

const HOST = '127.0.0.1';
const VIEW = 'skill-issue.dashboard';
const MAX_RESPONSE = 2 * 1024 * 1024;
const apiPath = /^\/api\/(?:[A-Za-z0-9_.~:-]+\/)*[A-Za-z0-9_.~:-]+$/;

function validateProxyRequest(method, path) {
  return ['GET', 'POST'].includes(method) && typeof path === 'string' && path.length <= 2048 &&
    !/\s/.test(path) && apiPath.test(path) && !path.split('/').some(part => part === '.' || part === '..');
}

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function validMessage({ method, path, body }) {
  return validateProxyRequest(method, path) && (body === undefined || (method === 'POST' && isObject(body)));
}

function loopback(connection, method, path, body, headers) {
  return new Promise((resolve, reject) => {
    const req = request({ hostname: HOST, port: connection.port, method, path, headers, agent: false }, response => {
      const chunks = [];
      let size = 0;
      response.on('data', chunk => {
        size += chunk.length;
        if (size > MAX_RESPONSE) req.destroy(new Error('skill-issue returned too much data.'));
        else chunks.push(chunk);
      });
      response.on('error', reject);
      response.on('end', () => resolve({ status: response.statusCode, text: Buffer.concat(chunks).toString('utf8') }));
    });
    const timer = setTimeout(() => req.destroy(new Error('skill-issue API request timed out.')), 8000);
    req.on('error', reject);
    req.on('close', () => clearTimeout(timer));
    req.end(body);
  });
}

function createProxyHandler(connection, send = loopback) {
  return async (message = {}) => {
    if (!isObject(message) || !validMessage(message)) {
      return { status: 400, error: 'Invalid skill-issue API request.' };
    }
    if (!connection) return { status: 503, error: 'skill-issue UI is unavailable.' };
    const { method, path, body } = message;
    const headers = { Host: `${HOST}:${connection.port}`, Authorization: `Bearer ${connection.token}` };
    try {
      const payload = method === 'POST' ? JSON.stringify(body ?? {}) : undefined;
      if (payload !== undefined) Object.assign(headers, {
        'Idempotency-Key': randomUUID(), 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(payload),
      });
      const { status, text } = await send(connection, method, path, payload, headers);
      if (status < 200 || status >= 300) return { status, error: `skill-issue API returned HTTP ${status}.` };
      return { status, data: JSON.parse(text) };
    } catch (error) {
      return { status: 502, error: error.message };
    }
  };
}

function sessionKey(row) {
  const valid = value => typeof value === 'string' && value.trim().length > 0;
  const child = row?.child_id_opt ?? null;
  if (!valid(row?.harness_id) || !valid(row?.host_session_id) || (child !== null && !valid(child))) return '';
  return JSON.stringify([row.harness_id, row.host_session_id, child]);
}

function resolveSessionSelection(sessions, key) {
  if (!key) return null;
  const matches = sessions.filter(row => sessionKey(row) === key);
  const session = matches[0];
  const unsafeSegment = /[^A-Za-z0-9_~.-]/;
  return matches.length === 1 && typeof session.session_pk === 'string' && session.session_pk.length > 0 &&
    !unsafeSegment.test(session.session_pk) && !['.', '..'].includes(session.session_pk) &&
    Number.isSafeInteger(session.context_generation) && session.context_generation >= 0 ? session : null;
}

async function readyConnection(line, pid) {
  const ready = JSON.parse(line);
  const match = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{0,4})$/.exec(ready.url);
  const port = Number(match?.[1]);
  if (ready.schema_version !== '1' || ready.pid !== pid || !isAbsolute(ready.token_file) || !(port <= 65535)) {
    throw new Error('Invalid skill-issue UI ready message.');
  }
  const file = JSON.parse(await readFile(ready.token_file, 'utf8'));
  if (file.pid !== pid || file.url !== ready.url || typeof file.token !== 'string' ||
      !/^[A-Za-z0-9_~+/=-]{32,512}$/.test(file.token)) {
    throw new Error('skill-issue UI capability does not match this process.');
  }
  return { port, token: file.token };
}

function startServer(binary, cwd, changed) {
  const child = spawn(binary, ['ui', '--port', '0', '--json-ready'], {
    cwd, stdio: ['ignore', 'pipe', 'ignore'], shell: false, windowsHide: true,
  });
  const server = { connection: null, error: '', stopped: false, stop };
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  const timer = setTimeout(() => fail('skill-issue UI startup timed out.'), 8000);

  function fail(message) {
    if (server.stopped) return;
    server.error = message;
    stop();
    changed();
  }

  function stop() {
    server.stopped = true;
    server.connection = null;
    clearTimeout(timer);
    lines.close();
    child.kill();
  }

  lines.once('line', line => {
    readyConnection(line, child.pid).then(connection => {
      if (server.stopped) return;
      clearTimeout(timer);
      server.connection = connection;
      changed();
    }).catch(error => fail(error.message));
  });
  child.once('error', error => fail(error.message));
  child.once('close', code => fail(`skill-issue UI exited (${code ?? 'signal'}).`));
  return server;
}

function dashboardBridge(vscode) {
  const pending = new Map();
  let sequence = 0;

  function call(path, body) {
    const id = ++sequence;
    const method = body === undefined ? 'GET' : 'POST';
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      vscode.postMessage({ type: 'api', id, path, method, body });
    });
  }

  function reply(data) {
    const task = pending.get(data.id);
    pending.delete(data.id);
    if (data.error) task?.reject(new Error(data.error));
    else task?.resolve(data.data);
  }
  return { call, reply };
}

function element(id) {
  return document.getElementById(id);
}

function append(tag, text, parent = element('content')) {
  const node = document.createElement(tag);
  node.textContent = text;
  parent.append(node);
  return node;
}

function showError(error) {
  element('message').textContent = error.message;
}

function button(label, action, disabled = false, parent = element('content')) {
  const node = append('button', label, parent);
  node.disabled = disabled;
  node.onclick = () => {
    node.disabled = true;
    action().catch(showError).finally(() => { node.disabled = disabled; });
  };
}

function renderOverview({ health, metrics, skills }) {
  const label = value => value ?? 'unknown';
  const percent = bps => Number.isFinite(bps) ? `${bps / 100}%` : 'unknown';
  append('p', `Scorer circuit: ${label(health.circuit_breaker)} · Pin: ${label(health.model_pin)}`);
  append('p', `Estimated tokens: ${label(metrics.net_tokens_saved_est)} saved · ${label(metrics.static_baseline_est)} baseline · ` +
    `${label(metrics.runtime_recommendations_est)} recommendations · ${label(metrics.loaded_skills_est)} loads · ${label(metrics.scorer_tokens_est)} scorer`);
  for (const skill of skills) {
    append('h3', `${skill.skill_id} · ${label(skill.delivery_state)}`);
    append('p', skill.last_reason ?? 'Routing reason unavailable');
    append('p', `Relevance ${percent(skill.last_probability_bps)} · Coherence ${percent(skill.ema_probability_bps)}`);
  }
}

function libraryView(state, call, refresh) {
  function skillControls(skill, session) {
    const root = encodeURIComponent(skill.scope_root_id).replaceAll('%3A', ':');
    const key = `${root}/${encodeURIComponent(skill.skill_id)}`;
    const scoped = `/api/v1/sessions/${session?.session_pk}/skills/${key}`;
    const generation = session?.context_generation;
    button('Load preview', async () => {
      const result = await call(`/api/v1/skills/${key}/preview`);
      if (result.read_only !== true || typeof result.content !== 'string') throw new Error('Read-only preview unavailable.');
      element('message').textContent = result.content;
    }, !session);
    const bound = state.skills.find(row => row.scope_root_id === skill.scope_root_id && row.skill_id === skill.skill_id);
    for (const [action, field, label] of [['pin', 'pinned', 'Pin'], ['mute', 'muted', 'Mute']]) {
      const enabled = bound?.[field] !== true;
      button(enabled ? label : `Un${label.toLowerCase()}`, async () => {
        await call(`${scoped}/${action}`, { [field]: enabled, expected_generation: generation });
        await refresh();
      }, !session);
    }
  }

  return session => {
    append('p', `~/.agents: ${state.health.indexed_skills ?? 'unknown'} indexed · ${state.health.issue_count ?? 'unknown'} issues`);
    for (const skill of state.library ?? []) {
      append('h3', skill.name ?? skill.skill_id);
      append('p', skill.description ?? '');
      for (const issue of skill.validation_issues ?? []) append('p', issue.message ?? String(issue));
      skillControls(skill, session);
    }
  };
}

function renderWorktrees({ sessions, all, root }) {
  const projects = new Set(sessions.map(row => row.project_key).filter(Boolean));
  const rows = all.filter(row => row.worktree_path === root || projects.has(row.project_key));
  for (const worktree of new Set(rows.map(row => row.worktree_path))) {
    append('p', `${worktree}: ${rows.filter(row => row.worktree_path === worktree).length} sessions`);
  }
  if (!rows.length) append('p', 'No worktree sessions reported.');
}

function showSessions({ sessions, key }) {
  const select = element('session');
  select.replaceChildren(new Option('Select a session', ''));
  for (const row of sessions.filter(row => resolveSessionSelection(sessions, sessionKey(row)))) {
    const label = [row.harness_id, row.host_session_id, row.child_id_opt].filter(Boolean).join(' / ');
    select.append(new Option(label, sessionKey(row)));
  }
  select.value = key;
}

function dashboardScript() {
  const vscode = acquireVsCodeApi();
  const { call, reply } = dashboardBridge(vscode);
  const state = { tab: 'Overview', key: '', readyKey: '', sessions: [], all: [], health: {}, metrics: {}, root: '', revision: 0, skills: [] };
  const api = '/api/v1';
  const doctor = async () => {
    const [report, probe] = await Promise.all([call(`${api}/doctor`), call(`${api}/doctor/run`, { probe_scorer: true })]);
    element('message').textContent = JSON.stringify({ diagnostics: report, probe }, null, 2);
  };
  const tabs = {
    Overview: () => renderOverview(state),
    Library: () => libraryView(state, call, refresh)(resolveSessionSelection(state.sessions, state.readyKey)),
    Worktrees: () => renderWorktrees(state),
    'Setup & Config': () => {
      append('p', 'Set skill-issue.binary to the executable on this workspace host. Hookah can run alongside skill-issue.');
      button('Run doctor', doctor);
    },
  };

  function render() {
    element('content').replaceChildren();
    for (const tab of element('tabs').children) tab.setAttribute('aria-pressed', String(tab.textContent === state.tab));
    tabs[state.tab]();
    const delivery = state.skills.filter(skill => skill.delivery_state === 'delivered').length;
    vscode.postMessage({ type: 'status', total: state.skills.length, delivery, savings: state.metrics.net_tokens_saved_est });
  }
  async function refresh() {
    const revision = ++state.revision;
    const [sessions, health, metrics, library] = await Promise.all(
      ['sessions', 'health', 'metrics/summary', 'skills'].map(path => call(`${api}/${path}`))
    );
    if (revision !== state.revision) return;
    const scoped = sessions.sessions.filter(row => row.worktree_path === state.root);
    const session = resolveSessionSelection(scoped, state.key);
    const detail = session ? await call(`${api}/sessions/${session.session_pk}`) : null;
    if (revision !== state.revision) return;
    const key = sessionKey(session);
    Object.assign(state, { key, readyKey: key, health, metrics, all: sessions.sessions, sessions: scoped,
      library: library.skills, skills: detail?.skills ?? [] });
    showSessions(state);
    render();
  }

  function update() {
    const current = refresh();
    const revision = state.revision;
    current.catch(error => {
      if (revision !== state.revision) return;
      Object.assign(state, { key: '', readyKey: '', sessions: [], skills: [], all: [], metrics: {}, health: {} });
      showSessions(state);
      render();
      showError(error);
    });
  }

  window.addEventListener('message', ({ data }) => {
    if (data.type === 'reply') reply(data);
    else if (data.type === 'workspace') {
      if (state.root !== data.root) state.key = '';
      state.root = data.root;
      update();
    }
  });
  element('session').onchange = () => {
    Object.assign(state, { key: element('session').value, readyKey: '', skills: [] });
    render();
    update();
  };
  for (const name of Object.keys(tabs)) {
    button(name, async () => { state.tab = name; render(); }, false, element('tabs'));
  }
  button('Refresh', refresh, false, element('actions'));
  element('session').disabled = false;
  vscode.postMessage({ type: 'ready' });
}

function buildWebviewHtml(nonce) {
  if (typeof nonce !== 'string' || !/^[A-Za-z0-9_-]+$/.test(nonce)) throw new Error('Invalid webview nonce.');
  const functions = [sessionKey, resolveSessionSelection, dashboardBridge, element, append, showError, button,
    renderOverview, libraryView, renderWorktrees, showSessions].join('\n');
  return `<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; connect-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}'">
<title>skill-issue Dashboard</title><style>
  body { padding: .65rem; color: var(--vscode-foreground); font-family: var(--vscode-font-family); }
  nav, #actions { display: flex; flex-wrap: wrap; gap: .4rem; margin-block: .65rem; }
  button, select { font: inherit; color: var(--vscode-button-foreground); background: var(--vscode-button-background);
    border: 1px solid var(--vscode-contrastBorder, transparent); border-radius: 3px; padding: .3rem .5rem; }
  select { max-width: 100%; color: var(--vscode-dropdown-foreground); background: var(--vscode-dropdown-background); }
  button[aria-pressed=true] { border-color: var(--vscode-focusBorder); }
  button:disabled { opacity: .55; }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; }
</style></head><body>
<label for="session">Session</label> <select id="session" disabled><option>Select a session</option></select>
<nav id="tabs" aria-label="Dashboard views"></nav><div id="actions"></div>
<main id="content"></main><pre id="message" role="status"></pre>
<script nonce="${nonce}">${functions}\n(${dashboardScript})();</script></body></html>`;
}

let disposeServers;

async function doctorCommand(proxy, window) {
  const result = await proxy({ method: 'POST', path: '/api/v1/doctor/run', body: { probe_scorer: true } });
  return result.error ? window.showErrorMessage(result.error) : window.showInformationMessage('skill-issue doctor probe queued.');
}

function activate(context) {
  const vscode = require('vscode');
  const { workspace, window, commands } = vscode;
  const servers = new Map();
  const status = window.createStatusBarItem(vscode.StatusBarAlignment.Left);
  status.text = 'skill-issue';
  status.command = 'skill-issue.openDashboard';
  status.show();
  let view;
  let listener;
  let renderedRoot;

  function root() {
    const active = window.activeTextEditor?.document.uri;
    const folder = active && workspace.getWorkspaceFolder(active);
    return (folder ?? workspace.workspaceFolders?.[0])?.uri.fsPath ?? '';
  }

  function tell() {
    Promise.resolve(view?.webview.postMessage({ type: 'workspace', root: root() }))
      .catch(error => console.error(error.message));
  }

  function sync(restart = false) {
    const folders = workspace.isTrusted ?
      (workspace.workspaceFolders ?? []).filter(folder => ['file', 'vscode-remote'].includes(folder.uri.scheme)) : [];
    const roots = new Set(folders.map(folder => folder.uri.fsPath));
    for (const [path, server] of servers) {
      if (roots.has(path) && !(restart && server.stopped)) continue;
      server.stop();
      servers.delete(path);
    }
    if (Array.from(servers.values()).some(server => !server.stopped && !server.connection)) return;
    const next = folders.find(folder => !servers.has(folder.uri.fsPath));
    if (!next) return;
    const path = next.uri.fsPath;
    const binary = workspace.getConfiguration('skill-issue', next.uri).get('binary', 'skill-issue');
    servers.set(path, startServer(binary, path, () => { sync(); if (root() === path) tell(); }));
  }

  function renderView() {
    const path = root();
    if (!view || renderedRoot?.path === path) return;
    listener?.dispose();
    const binding = { path };
    renderedRoot = binding;
    status.text = 'skill-issue';
    const webview = view.webview;
    webview.html = buildWebviewHtml(randomBytes(24).toString('base64url'));
    listener = webview.onDidReceiveMessage(async message => {
      if (!isObject(message)) return;
      const server = servers.get(path);
      if (message.type === 'ready') return tell();
      if (message.type === 'status') {
        const { delivery, total, savings } = message;
        status.text = `skill-issue · ${Number(delivery)}/${Number(total)} delivered · ${Number.isFinite(savings) ? savings : '—'} tokens`;
      }
      if (message.type !== 'api') return;
      const reply = await createProxyHandler(server?.connection)(message);
      if (renderedRoot === binding) await webview.postMessage({ type: 'reply', id: message.id, ...reply });
    });
  }

  disposeServers = () => { servers.forEach(server => server.stop()); servers.clear(); };
  const refresh = () => { sync(true); tell(); };
  const timer = setInterval(() => { if (view?.visible) refresh(); }, 10_000);
  context.subscriptions.push(status, { dispose: () => clearInterval(timer) }, {
    dispose: () => { listener?.dispose(); deactivate(); },
  }, window.registerWebviewViewProvider(VIEW, {
    resolveWebviewView(next) {
      view = next;
      view.webview.options = { enableScripts: true, localResourceRoots: [] };
      renderedRoot = undefined;
      view.onDidDispose(() => { listener?.dispose(); view = undefined; });
      renderView();
    },
  }), workspace.onDidChangeWorkspaceFolders(() => { sync(); renderView(); }),
  workspace.onDidGrantWorkspaceTrust(refresh), window.onDidChangeActiveTextEditor(renderView),
  commands.registerCommand('skill-issue.openDashboard', () => commands.executeCommand(`${VIEW}.focus`)),
  commands.registerCommand('skill-issue.refresh', refresh),
  commands.registerCommand('skill-issue.doctor', () => doctorCommand(createProxyHandler(servers.get(root())?.connection), window)));
  sync();
}

function deactivate() {
  disposeServers?.();
}

module.exports = { activate, deactivate, validateProxyRequest, buildWebviewHtml, resolveSessionSelection, createProxyHandler, readyConnection };
