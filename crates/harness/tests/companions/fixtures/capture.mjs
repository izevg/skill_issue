import { readFile, writeFile } from 'node:fs/promises';
import { api, completed, readReady, sandbox, start } from '../support/runtime.mjs';
import { seedSession } from '../support/session.mjs';

const file = new URL('./producer-v1.json', import.meta.url);
const volatile = new Set([
  'generated_at_ms', 'last_event_at_ms', 'updated_at_ms', 'created_at_ms', 'completed_at_ms',
  'p50_ms', 'p95_ms', 'latency_p50_ms', 'latency_p95_ms', 'db_size_bytes',
]);

function normalize(value, home) {
  const data = JSON.stringify(value, function normalizeField(key, entry) {
    if (typeof entry === 'number' && volatile.has(key)) return 1;
    if (typeof entry !== 'string') return entry;
    if (key === 'operation_id') return 'fixture-operation';
    if (key === 'target' || (key === 'version' && !this.skill_id)) return '<' + key + '>';
    if (key === 'scorer_host') return '127.0.0.1:1';
    return entry.replaceAll(home, '/fixture');
  });
  return JSON.parse(data);
}

export async function capture(cleanup) {
  const fixture = await sandbox(cleanup);
  const cwd = fixture.project;
  await fixture.run(['index', 'refresh']);
  const host = 'browser-session';
  const parent = seedSession(fixture, { host });
  const child = seedSession(fixture, { host, child: 'agent', parent });
  const launching = start(fixture, cleanup, ['ui', '--port', '0', '--json-ready']);
  const [line] = await launching.output;
  const connection = await readReady(line);
  const reads = ['health', 'sessions', 'snapshot', 'doctor', 'skills', 'metrics/summary', 'sessions/' + child,
    'skills/global/pdf-extract/preview'];
  const values = await Promise.all(reads.map(path => api(connection, path)));
  const [health, sessions, snapshot, doctor, library, metrics, detail, preview] = values;
  // The sessions list is recency-ordered. Keep stable IDs in the checked-in capture.
  sessions.sessions.sort((a, b) => a.session_pk.localeCompare(b.session_pk));
  const accepted = await api(connection, 'doctor/run', { probe_scorer: true });
  const operation = await completed(connection, accepted.operation_id);
  const http = normalize({ health, sessions, snapshot, doctor, library, metrics, detail, preview, accepted, operation }, fixture.home);
  const cli = await captureCli(cleanup, fixture, cwd);
  return { fixture_version: 1, http, cli };
}

async function probe(fixture, cwd) {
  const { stdout } = await fixture.run(['doctor', '--json', '--probe-scorer'], cwd);
  return normalize(JSON.parse(stdout), fixture.home);
}

async function captureCli(cleanup, fixture, cwd) {
  const skipped = await sandbox(cleanup, { enabled: false });
  const degraded = await sandbox(cleanup, { status: 404 });
  const { stdout } = await fixture.run(['doctor', '--json'], cwd);
  return {
    doctor: normalize(JSON.parse(stdout), fixture.home),
    ok: await probe(fixture, cwd),
    skipped: await probe(skipped, skipped.project),
    degraded: await probe(degraded, degraded.project),
  };
}

export async function producerFixture() {
  return JSON.parse(await readFile(file, 'utf8'));
}

if (process.argv[1] && import.meta.url === new URL(process.argv[1], 'file:').href) {
  const cleanups = [];
  try {
    const captured = await capture(action => cleanups.push(action));
    await writeFile(file, JSON.stringify(captured, null, 2) + '\n');
  } finally {
    for (const cleanup of cleanups.reverse()) await cleanup();
  }
}
