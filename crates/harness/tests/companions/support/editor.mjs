import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { compileFunction } from 'node:vm';
import { processOutput } from './runtime.mjs';

const extension = new URL('../../../src/plugins/vscode/extension/extension.js', import.meta.url);
const require = createRequire(extension);

export function loadEditor(overrides = {}) {
  const module = { exports: {} };
  const initialize = compileFunction(readFileSync(extension, 'utf8'), ['require', 'module']);
  initialize(name => overrides[name] ?? require(name), module);
  return module.exports;
}

export function editorHost({ folders, binary, cleanup, env, launch = spawn, render = () => {}, publish = () => {} }) {
  const events = new Map();
  const commands = new Map();
  const posts = [];
  const notices = [];
  const children = [];
  const context = { subscriptions: [] };
  const disposable = { dispose() {} };
  const event = key => callback => {
    events.set(key, callback);
    return { dispose: () => events.delete(key) };
  };
  const folder = fsPath => ({ uri: { scheme: 'file', fsPath } });
  const workspace = {
    isTrusted: true, workspaceFolders: folders.map(folder),
    getWorkspaceFolder: uri => workspace.workspaceFolders.find(value => value.uri.fsPath === uri.fsPath),
    getConfiguration: () => ({ get: () => binary }),
    onDidGrantWorkspaceTrust: () => disposable,
    onDidChangeWorkspaceFolders: event('folders'),
  };
  const window = {
    createStatusBarItem: () => ({ show() {}, dispose() {} }),
    onDidChangeActiveTextEditor: event('focus'),
    registerWebviewViewProvider: eventProvider,
    showInformationMessage: text => notices.push(['info', text]),
    showWarningMessage: text => notices.push(['warning', text]),
    showErrorMessage: text => notices.push(['error', text]),
  };
  function eventProvider(_id, provider) { return event('view')(provider); }
  const vscode = { workspace, window, StatusBarAlignment: { Left: 1 }, commands: {
    registerCommand(id, command) { commands.set(id, command); return disposable; },
  } };
  const webview = {
    set html(html) { render(html); },
    onDidReceiveMessage: event('message'),
    async postMessage(data) { posts.push(data); await publish(data); },
  };
  const plugin = loadEditor({ vscode, 'node:child_process': { spawn(executable, args, options) {
    const child = launch(executable, args, { ...options, env, stdio: ['ignore', 'pipe', 'pipe'] });
    children.push(processOutput(child, cleanup, 1));
    return child;
  } } });
  cleanup(() => context.subscriptions.forEach(subscription => subscription.dispose()));
  plugin.activate(context);
  events.get('view').resolveWebviewView({ webview, onDidDispose: event('dispose') });
  return { posts, children, commands, notices,
    receive: data => events.get('message')(data),
    focus(fsPath) {
      window.activeTextEditor = { document: { uri: { fsPath } } };
      events.get('focus')();
    },
    remove(path) {
      workspace.workspaceFolders = workspace.workspaceFolders.filter(entry => entry.uri.fsPath !== path);
      events.get('folders')();
    },
  };
}
