# Companion UI Observability and Control Protocol (`v0.1.0`)

`skill-issue ui` exposes a loopback-only (`127.0.0.1`) HTTP JSON + Server-Sent Events (SSE) API so **Orca**, **T3 Code**, and **VS Code / Cursor** companion plugins (and the built-in local browser view) share one contract for live observability and user control.

## Security, Authentication, and Binding Rules

- Bind only `127.0.0.1:<port>`. Require exactly one `Host` equal to the bound authority on every route. Reject malformed or multiple Host/Origin headers, and require any `Origin` to equal `http://127.0.0.1:<port>`. Enable no cross-origin requests.
- Require `Authorization: Bearer <capability_token>` on every state endpoint, including SSE. SSE uses authenticated `fetch()` and reads its response stream. Send `Last-Event-ID` in the same authenticated fetch when resuming. A request without Origin is allowed for an authenticated API call with the correct Host, including same-origin browser GET requests. Reject query-string credentials. Never use cookies for bearer delivery. Only static shell assets and the dedicated bootstrap exchange below work without the API bearer.
- The local IPC discovery file `~/.cache/skill-issue/ui-session.json` contains `{url,pid,port,token,started_at_ms}` with a random 256-bit token bound to the current UI process. Write atomically with mode `0600` or a user-only Windows ACL. Delete on graceful exit and reject/clean stale launches. Restrict the file and issuer to the operator account. The scorer credential uses a separate policy and never appears in UI responses. UI state excludes raw user prompts and full transcripts.

### Built-in browser capability handoff

On `--open` the local launcher mints a random, one-use bootstrap capability bound to the exact launch and authority, with a 30-second TTL. Open the static shell at `http://127.0.0.1:<port>/#bootstrap=<capability>`. The shell reads the fragment and clears it immediately with `history.replaceState` before network activity. Serve no third-party scripts, and use `Referrer-Policy: no-referrer`, a same-origin CSP, and `Cache-Control: no-store` for the shell and exchange.

The shell sends a same-origin `POST /bootstrap` with `Content-Type: application/json` and `{"capability":"..."}`. Require exact Host **and** exact Origin on this route and accept the capability only while live and unconsumed. Its validation and consumption are atomic. Return a launch-lifetime, operator-scoped browser bearer in the response body. Keep that bearer in memory for authenticated fetch requests, including reconnects. Reloading without the in-memory bearer requires a new local launch handoff. The bootstrap endpoint serves no state or credential for missing, expired or already used capabilities. The static shell can load without Origin and serves no state.

## Discovery Handshake

When launched with `skill-issue ui --json-ready`, emits exactly one ready JSON line on `stdout`:

```json
{
  "schema_version": "1",
  "url": "http://127.0.0.1:43817",
  "pid": 48210,
  "token_file": "/Users/example/.cache/skill-issue/ui-session.json"
}
```

## Read Endpoints (All Authenticated, Strictly Read-Only)

All responses include `"schema_version": "1"` and `"generated_at_ms"`. **Reading or previewing a skill in the UI NEVER mutates `session_skill_states` and NEVER marks a skill `delivered`.**

| Method & Path | Query Params | Returns |
|---|---|---|
| `GET /api/v1/health` | — | Binary version, SQLite WAL status, indexed skill count, issue count, `SYSTEMONE_MODEL_URL` host (never full secret), `SYSTEMONE_MODEL_PIN`, circuit breaker state (`closed`/`open`/`half_open`), `probe_epoch`, latency p50/p95, degraded reasons. |
| `GET /api/v1/sessions` | `project_key?`, `limit?` | Recent/active sessions keyed by `session_pk` (`harness_id`, `host_session_id`, `project_key`, `worktree_path`, `parent_session_pk`, `context_generation`, `active_phase`, `is_pinned`, counts by delivery state, token savings summary). |
| `GET /api/v1/snapshot` | `session_pk?` | Atomic state snapshot for a feed subscription, including relevant session, library, health, and metrics state and `snapshot_event_seq`. |
| `GET /api/v1/sessions/{session_pk}` | — | Full session snapshot with `snapshot_event_seq` watermark: every tracked `(scope_root_id, skill_id)` with `delivery_state`, `delivered_via`, `content_fingerprint`, `last_probability_bps`, `ema_probability_bps`, `last_tier`, `last_reason`, `recommended_count`, `updated_at_ms`, and `pinned`/`muted` flags. |
| `GET /api/v1/skills` | `q?`, `issues_only?`, `project_key?` | Scoped library catalog metadata (`scope_root_id`, `skill_id`, `name`, `description`, `version`, `token_estimate`, `keywords`, `resource_count`, `validation_issues[]`). |
| `GET /api/v1/skills/{scope_root_id}/{skill_id}/preview` | — | **Read-only** preview of canonical `SKILL.md` metadata/content (`read_only: true`, zero FSM mutation, zero `delivered` side effect). |
| `GET /api/v1/metrics/summary` | `window_hours?` (default `24`) | Token economics (`static_baseline_est`, `runtime_recommendations_est`, `loaded_skills_est`, `scorer_tokens_est`, `net_tokens_saved_est`), cache hit rate, scorer calls, abstention rate, duplicate suppressions, latency p50/p95. |
| `GET /api/v1/doctor` | — | Same structured diagnostic report as `skill-issue doctor --json`. |
| `GET /api/v1/events/stream` | `session_pk?` | Authenticated SSE (`text/event-stream`) streaming atomic deltas from `state_events` (using an `Authorization: Bearer` fetch stream). |

### Atomic Event Cursor, SSE `id:`, and Snapshot Resync

- Every state-changing transaction (hook push, MCP/CLI load, invalidation, UI pin/mute, reindex, breaker transition) inserts into SQLite `state_events` in the **same `BEGIN IMMEDIATE` commit**, assigning a strictly monotonic integer `event_seq`.
- Every durable SSE delta includes `id: <event_seq>`:

```text
id: 412
event: skill_state_changed
data: {"schema_version":"1","event_seq":412,"session_pk":"spk_...","scope_root_id":"global","skill_id":"docx-ooxml","delivery_state":"delivered","delivered_via":"mcp","context_generation":1,"ema_probability_bps":8900,"updated_at_ms":1798486966000}

id: 413
event: scorer_health_changed
data: {"schema_version":"1","event_seq":413,"circuit_breaker":"open","last_error_kind":"transport","open_until_ms":1798487026000}

id: 414
event: library_updated
data: {"schema_version":"1","event_seq":414,"indexed_skills":43,"issue_count":0,"updated_at_ms":1798486970000}

id: 415
event: token_metrics_updated
data: {"schema_version":"1","event_seq":415,"session_pk":"spk_...","tokens_saved_est":3840,"tokens_spent_est":610}
```

In one SQLite read transaction, read all requested snapshot state, `pruned_through`, and `snapshot_event_seq = COALESCE(MAX(state_events.event_seq), 0)`. Client resumption uses only `snapshot_event_seq` after replacing local state. In a write transaction, prune only the contiguous oldest prefix with `created_at_ms < now_ms - 86_400_000` **and** outside the latest `10_000` rows. Advance `pruned_through` to the largest deleted `event_seq` (initially `0`). A cursor is replayable iff `pruned_through <= cursor <= COALESCE(MAX(state_events.event_seq), 0)`. Replay rows with `event_seq > cursor` in ascending order. Missing cursor requests a resync. Pruning preserves the newest row once the feed is nonempty, so an empty table has watermark `0`.

Each SSE poll reads the bounds and a batch of rows in one transaction. Release it before writing to clients. Apply the subscription filter after scanning the ordered batch. The server advances its internal scan cursor over skipped rows. The client stores the last matching delivered ID or its snapshot cursor. On a gap, a future cursor or absent cursor, send `event: resync_required` without an `id`, optionally including diagnostic `latest_event_seq`, and end the stream. Fetch `GET /api/v1/snapshot` for the same subscription, replace local state, and reconnect with that response's `snapshot_event_seq`. An earlier notice watermark cannot be used as a resume cursor.

## Control Endpoints (Authenticated, Idempotent, Generation-Guarded)

For state-changing controls require `Idempotency-Key: <opaque-uuid>`. The server derives a stable local operator principal from the authenticated capability record (unchanged across UI restarts and token rotation for the same operator). Authenticate and validate operation, target, key and body schema before receipt lookup. Compute SHA-256 over the canonical validated JSON body, including expected generation and confirmation fields. Sort object keys, reject duplicate keys, and encode typed integer and boolean fields canonically. The SQLite receipt key is `(principal_id, method + normalized route and target, Idempotency-Key)`. Record digest, full response JSON, HTTP status and expiry. Use a 24-hour TTL from commit. Prune at `expires_at_ms <= now_ms`. Keys are retryable within that TTL. Use a fresh key for each new intent.

Within one `BEGIN IMMEDIATE`, first inspect the unexpired receipt. An equal digest returns the stored status and payload before any generation check or work. A different digest returns HTTP `409` with `IDEMPOTENCY_KEY_REUSED`. With no live receipt, evaluate `expected_generation` for session mutations (HTTP `409`, `GENERATION_MISMATCH` on mismatch), apply the accepted mutation and append its SSE event, and insert the response receipt in the same commit. Persist deterministic generation failures too, with no state delta. Transient pre-commit storage errors roll back the receipt and mutation. Respond after commit. Replays do not add SSE events.

Pin, mute and invalidation complete in this transaction. Reindex, file repair/rollback and a live doctor run accept a durable operation with a `202` receipt, operation row and `operation_queued` SSE event in the same transaction. Expose operation status through `GET /api/v1/operations/{operation_id}`. The worker persists a write intent and backup identity before filesystem commit, then reconciles the exact pre/post-images after interruption using the shared guarded replacement. A verified post-image completes indexing and status publication atomically with the completion SSE event. A mismatch requires the operator flow in the repair spec. Replaying a control only returns the original operation handle. The repair plan and read-only doctor report require no control receipt. The queued live doctor probe uses the scorer's own fenced health transition and records its result through the operation status feed.

Only a verified host receipt may establish delivery. UI reads and controls can request or influence recommendations via pin/mute, with no delivery channel.

| Method & Path | Body | Effect |
|---|---|---|
| `POST /api/v1/sessions/{session_pk}/skills/{scope_root_id}/{skill_id}/pin` | `{"pinned": true, "expected_generation": 1}` | Pins/unpins skill for the session (promotes eligibility on the next host hook turn; never marks `delivered`). |
| `POST /api/v1/sessions/{session_pk}/skills/{scope_root_id}/{skill_id}/mute` | `{"muted": true, "expected_generation": 1}` | Suppresses push recommendations for this skill in the session (beats pin and prerequisites). |
| `POST /api/v1/sessions/{session_pk}/invalidate` | `{"reason": "manual", "expected_generation": 1}` | Increments `context_generation` atomically (at most once per `Idempotency-Key`!) and marks non-`discovered` bindings `stale`. |
| `POST /api/v1/library/reindex` | `{"full": false}` | Queues an incremental or full scan. The committed index emits `library_updated`. |
| `POST /api/v1/library/repair/plan` | `{"scope_root_id": "...", "skill_id": "..."}` | Returns read-only frontmatter-only `suggested_fix_json` diff preview, `plan_id`, canonical target and both image hashes. |
| `POST /api/v1/library/repair/apply` | `{"scope_root_id": "...", "skill_id": "...", "plan_id": "...", "expect_sha256": "...", "confirm_maintenance": false}` | Queue the exact approved frontmatter plan under the shared guard. |
| `POST /api/v1/library/repair/rollback` | `{"scope_root_id": "...", "skill_id": "...", "backup_id": "...", "confirm_maintenance": false}` (`backup_id` optional) | Resolve scoped backup and queue the guarded reversal. Fallback selection matches the live post-image. |
| `GET /api/v1/operations/{operation_id}` | — | Authenticated read of queued operation outcome. |
| `POST /api/v1/doctor/run` | `{"probe_scorer": true}` | Queues live `doctor`. Read the operation result for updated diagnostics. |

## Host Companion Integration Notes

| Companion Host | Consumption Pattern |
|---|---|
| **Orca** | Launches or attaches via `ui-session.json` (`Bearer` header); renders per-worktree/session badge, live skill states, token savings, and Pin/Mute/Doctor actions. |
| **T3 Code** | Streams authenticated SSE filtered by active `session_pk`; displays live score/reason tooltips (`ema_probability_bps`, `last_reason`, `delivered_via`). |
| **VS Code / Cursor** | Sidebar webview + status bar backed exclusively by `/api/v1/*` JSON + SSE; never opens `state.db` directly. |
