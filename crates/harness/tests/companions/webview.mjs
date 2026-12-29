import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { setImmediate } from 'node:timers/promises';
import vm from 'node:vm';

const extension = new URL('../../src/plugins/vscode/extension/extension.js', import.meta.url);

function node(tag) {
  return {
    tag,
    children: [],
    append(...children) { this.children.push(...children); },
    replaceChildren(...children) { this.children = children; },
    setAttribute() {},
  };
}

class Option {
  constructor(textContent, value) {
    Object.assign(this, { textContent, value });
  }
}

export async function openLibrary(html, session, scope = 'global', proxy = async () => ({
  error: 'Unexpected webview API request.',
})) {
  const elements = new Map(['actions', 'content', 'message', 'session', 'tabs'].map(id => [id, node(id)]));
  const requests = [];
  const skill = { skill_id: 'sql-opt', scope_root_id: scope, pinned: false };
  const responses = new Map([
    ['/api/v1/sessions', { sessions: [session] }],
    ['/api/v1/health', { indexed_skills: 1, issue_count: 0 }],
    ['/api/v1/metrics/summary', { net_tokens_saved_est: 10 }],
    ['/api/v1/skills', { skills: [skill] }],
    [`/api/v1/sessions/${session.session_pk}`, { skills: [skill] }],
  ]);
  let response = Promise.resolve();
  const listeners = new Map();
  const emit = data => listeners.get('message')({ data });
  const messages = {
    api(message) {
      requests.push(message);
      const data = responses.get(message.path);
      response = Promise.resolve(data && { data }).then(reply => reply ?? proxy(message))
        .then(reply => emit({ type: 'reply', id: message.id, ...reply }));
    },
    ready() { emit({ type: 'workspace', root: session.worktree_path }); },
    status() {},
  };
  const globals = {
    Option,
    document: { createElement: node, getElementById: id => elements.get(id) },
    window: { addEventListener: (event, callback) => listeners.set(event, callback) },
    acquireVsCodeApi: () => ({ postMessage: message => messages[message.type](message) }),
  };
  const script = html.match(/<script nonce="[^"]+">([\s\S]+)<\/script>/)[1];
  vm.runInNewContext(script, globals);
  await setImmediate();
  const library = elements.get('tabs').children.find(child => child.textContent === 'Library');
  library.onclick();
  return {
    requests,
    pick(key) {
      const picker = elements.get('session');
      picker.value = key;
      picker.onchange();
      return setImmediate();
    },
    buttons: () => elements.get('content').children.filter(child => child.tag === 'button'),
    async press(label) {
      elements.get('content').children.find(child => child.textContent === label).onclick();
      await response;
      await setImmediate();
      return elements.get('message').textContent;
    },
  };
}

function editorModule(host, start) {
  const require = createRequire(extension);
  const names = ['node:crypto', 'node:fs/promises', 'node:http', 'node:path', 'node:readline'];
  const dependencies = new Map(names.map(name => [name, require(name)]));
  dependencies.set('vscode', host);
  dependencies.set('node:child_process', { spawn: start });
  const module = { exports: {} };
  const initialize = vm.compileFunction(readFileSync(extension, 'utf8'), ['exports', 'require', 'module']);
  initialize(module.exports, name => dependencies.get(name), module);
  return module.exports;
}

export function startEditor(t, script = 'setInterval(() => {}, 1000)') {
  const events = new Map();
  const posts = [];
  const children = [];
  const context = { subscriptions: [] };
  const disposable = { dispose() {} };
  const workspace = {
    isTrusted: true,
    workspaceFolders: [{ uri: { scheme: 'file', fsPath: process.cwd() } }],
    getConfiguration: () => ({ get: () => 'configured-skill-issue' }),
    onDidGrantWorkspaceTrust: () => disposable,
    onDidChangeWorkspaceFolders: handler => events.set('folders', handler) && disposable,
  };
  const host = {
    workspace, StatusBarAlignment: { Left: 1 },
    commands: { registerCommand: () => disposable },
    window: {
      createStatusBarItem: () => ({ show() {}, dispose() {} }),
      onDidChangeActiveTextEditor: () => disposable,
      registerWebviewViewProvider: (_id, provider) => events.set('view', provider) && disposable,
    },
  };
  const webview = {
    onDidReceiveMessage: handler => events.set('message', handler) && disposable,
    postMessage: async data => posts.push(data),
  };
  const plugin = editorModule(host, (binary, args, options) => {
    const child = spawn(process.execPath, ['-e', script], options);
    children.push({ child, binary, args });
    return child;
  });
  t.after(() => context.subscriptions.forEach(subscription => subscription.dispose()));
  plugin.activate(context);
  events.get('view').resolveWebviewView({ webview, onDidDispose() {} });
  return {
    posts, children, plugin,
    receive: events.get('message'),
    removeFolder() {
      workspace.workspaceFolders = [];
      events.get('folders')();
    },
  };
}
