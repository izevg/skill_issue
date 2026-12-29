import { setImmediate } from 'node:timers/promises';
import vm from 'node:vm';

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

export async function openLibrary(html, session) {
  const elements = new Map(['actions', 'content', 'message', 'session', 'tabs'].map(id => [id, node(id)]));
  const requests = [];
  const skill = { skill_id: 'sql-opt', scope_root_id: 'global', pinned: false };
  const responses = new Map([
    ['/api/v1/sessions', { sessions: [session] }],
    ['/api/v1/health', { indexed_skills: 1, issue_count: 0 }],
    ['/api/v1/metrics/summary', { net_tokens_saved_est: 10 }],
    ['/api/v1/skills', { skills: [skill] }],
    [`/api/v1/sessions/${session.session_pk}`, { skills: [skill] }],
    [`/api/v1/sessions/${session.session_pk}/skills/global/sql-opt/pin`, {}],
  ]);
  const listeners = new Map();
  const emit = data => listeners.get('message')({ data });
  const messages = {
    api(message) {
      requests.push(message);
      emit({ type: 'reply', id: message.id, data: responses.get(message.path) });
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
  };
}
