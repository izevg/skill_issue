import { createHash } from 'node:crypto';
import { DatabaseSync } from 'node:sqlite';
import { skill } from './runtime.mjs';

function identity(host, child) {
  if (!child) return ['root', host, { Root: host }];
  const compound = host.length + ':' + host + child;
  return ['child', compound, { Child: compound }];
}

// Seed only an existing session. The compiled producer initializes and migrates the
// store, indexes SKILL.md, serves all projections and commits all browser controls.
export function seedSession(fixture, { host = 'browser-session', child, parent = null, cwd = fixture.project }) {
  const [kind, value, stored] = identity(host, child);
  const pk = createHash('sha256').update('codex\0v1:' + kind + ':' + value.length + ':' + value).digest('hex');
  const db = new DatabaseSync(fixture.db);
  try {
    insertSession(db, { pk, stored, cwd, parent });
    return pk;
  } finally {
    db.close();
  }
}

function insertSession(db, { pk, stored, cwd, parent }) {
  const at = Date.now();
  db.prepare(`
    INSERT INTO sessions
      (session_pk, harness_id, host_session_id, project_key, worktree_path, parent_session_pk, created_at_ms, updated_at_ms)
    VALUES (?, '"Codex"', ?, ?, ?, ?, ?, ?)
  `).run(pk, JSON.stringify(stored), cwd, cwd, parent, at, at);
  db.prepare(`
    INSERT INTO session_skill_states
      (session_pk, scope_root_id, skill_id, content_fingerprint, context_generation, delivery_state,
       last_probability_bps, ema_probability_bps, last_tier, score_eligible, last_reason, recommended_count, updated_at_ms)
    SELECT ?, scope_root_id, skill_id, content_fingerprint, 1, 'recommended', 8950, 8700, 'optional', 1, 'fixture', 1, ?
    FROM skills WHERE scope_root_id = 'global' AND skill_id = ?
  `).run(pk, at, skill);
  db.prepare("INSERT INTO telemetry_events (session_pk,event_kind,status,tokens_saved_est,created_at_ms) VALUES (?,'static_baseline','ok',120,?)")
    .run(pk, at);
  db.prepare("INSERT INTO state_events (session_pk,event_type,payload_json,created_at_ms) VALUES (?,'session_started','{}',?)")
    .run(pk, at);
}
