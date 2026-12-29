import activate from '../../../src/plugins/orca/plugin/src/worker.ts';

export function orcaHost(path, binary = 'skill-issue') {
  const panels = new Map();
  const events = new Map();
  const hooks = new Map();
  const calls = [];
  const logs = [];
  const worktree = { id: 'workspace', name: 'Local', path, kind: 'worktree', hostId: 'local' };
  const settled = Promise.withResolvers();
  const responses = new Map([
    ['workspace.readContext', () => ({ workspaceId: worktree.id })],
    ['workspace.list', () => ({ workspaces: [worktree] })],
    ['statusBar.update', settled.resolve],
    ['notifications.show', () => undefined],
  ]);
  const settings = { binary, setup: 'suggest' };
  const api = {
    settings: { get: async () => settings },
    host: { call: async (id, data) => { calls.push([id, data]); return responses.get(id)(data); } },
    panels: { handle: (id, callback) => panels.set(id, callback), post() {} },
    commands: { register() {} },
    events: { on: (event, callback) => events.set(event, callback) },
    hooks: { on: (event, callback) => hooks.set(event, callback) },
    log(message) { logs.push(message); settled.resolve(); },
  };
  return { api, panels, events, hooks, calls, logs, settled: settled.promise };
}

export async function startOrca(path, binary) {
  const host = orcaHost(path, binary);
  activate(host.api);
  await host.settled;
  return host;
}
