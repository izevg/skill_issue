import { execFile, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';

const exec = promisify(execFile);
export const skill = 'pdf-extract';
export const skillSource = '---\nname: pdf-extract\ndescription: Extract PDF tables into CSV.\nkeywords: [pdf, tables]\n---\n\n# Extract PDF tables\n';

export async function write(path, data) {
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, data);
}

export async function loopback(handler) {
  const server = createServer(handler);
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = server.address().port;
  return { port, url: 'http://127.0.0.1:' + port, close: () => {
    server.closeAllConnections();
    return promisify(server.close.bind(server))();
  } };
}

export async function sandbox(cleanup, { status = 200, cache = 'override', enabled = true } = {}) {
  const base = await mkdtemp(join(tmpdir(), 'skill-issue-companions-'));
  cleanup(() => rm(base, { recursive: true, force: true }));
  const home = await realpath(base);
  const project = join(home, 'workspace');
  const xdg = join(home, 'xdg-cache');
  const config = join(home, 'config');
  const db = join(home, 'data', 'state.db');
  const cacheDir = { override: join(home, 'override-cache'), xdg: join(xdg, 'skill-issue') }[cache];
  const scorer = await loopback((req, res) => {
    req.resume();
    res.writeHead(status, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ answers: { s0: { type: 'noul', noul: 0.8 } } }));
  });
  cleanup(scorer.close);
  const env = {
    PATH: process.env.PATH, HOME: home, USERPROFILE: home,
    XDG_CONFIG_HOME: config, XDG_CACHE_HOME: xdg, APPDATA: config,
    SKILL_ISSUE_DATA_DIR: dirname(db), SKILL_ISSUE_DB: db,
    SKILL_ISSUE_NO_UPDATE: '1', SYSTEMONE_MODEL_URL: scorer.url,
    SYSTEMONE_MODEL_PIN: 'fixture@1.0.0',
  };
  if (cache === 'override') env.SKILL_ISSUE_CACHE_DIR = cacheDir;
  await Promise.all([
    mkdir(project),
    write(join(config, 'skill-issue', 'config.toml'), '[scorer]\nenabled = ' + enabled + '\n'),
    write(join(home, '.agents', 'skills', skill, 'SKILL.md'), skillSource),
    write(join(home, '.codex', 'skills', 'native-example', 'SKILL.md'), skillSource),
  ]);
  return { project, home, env, db, cacheDir, run: (args, cwd = project) => exec(binary(), args, { cwd, env, timeout: 8000 }) };
}

export function binary() {
  if (!process.env.COMPANION_BINARY) throw new Error('Set COMPANION_BINARY to the compiled skill-issue executable.');
  return process.env.COMPANION_BINARY;
}

async function stop(child, closed) {
  child.kill();
  const timeout = new AbortController();
  try {
    await Promise.race([closed, delay(1500, undefined, { signal: timeout.signal }).then(() => {
      child.kill('SIGKILL');
      return closed;
    })]);
  } finally {
    timeout.abort();
  }
}

export function processOutput(child, cleanup, count) {
  const closed = new Promise(resolve => child.once('close', (...result) => resolve(result)));
  cleanup(() => stop(child, closed));
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  let stderr = '';
  child.stderr?.on('data', chunk => { stderr += chunk; });
  const output = new Promise((resolve, reject) => {
    const collected = [];
    lines.on('line', line => {
      collected.push(line);
      if (collected.length === count) resolve(collected);
    });
    child.once('error', reject);
    closed.then(([code]) => reject(new Error('skill-issue exited (' + code + '): ' + stderr)));
  });
  return { output, closed };
}

export function start(fixture, cleanup, args, count = 1, cwd = fixture.project) {
  const child = spawn(binary(), args, { cwd, env: fixture.env, stdio: ['ignore', 'pipe', 'pipe'] });
  return processOutput(child, cleanup, count);
}

export async function readReady(line) {
  const ready = JSON.parse(line);
  const { token } = JSON.parse(await readFile(ready.token_file, 'utf8'));
  return { ...ready, token };
}

export async function api(connection, path, body) {
  const headers = { Authorization: 'Bearer ' + connection.token };
  const init = { headers, signal: AbortSignal.timeout(3000), redirect: 'error' };
  if (body !== undefined) {
    init.method = 'POST';
    init.body = JSON.stringify(body);
    headers['Content-Type'] = 'application/json';
    headers['Idempotency-Key'] = randomUUID();
  }
  const response = await fetch(connection.url + '/api/v1/' + path, init);
  if (!response.ok) throw new Error(path + ' HTTP ' + response.status + ': ' + await response.text());
  return response.json();
}

export async function completed(connection, id) {
  for (let index = 0; index < 50; index++) {
    const operation = await api(connection, 'operations/' + id);
    if (!['queued', 'running'].includes(operation.status)) return operation;
    await delay(50);
  }
  throw new Error('Doctor operation did not reach terminal state.');
}
