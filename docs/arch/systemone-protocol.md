# System One Wire Protocol

`skill-issue` speaks exactly **one** semantic scoring wire protocol:

```text
POST {SYSTEMONE_MODEL_URL}
```

There is no second scoring API, no vendor-specific SDK, and no hardcoded endpoint or model default in `skill-issue`. Both `SYSTEMONE_MODEL_URL` and `SYSTEMONE_MODEL_PIN` are mandatory explicit operator settings.

## Mandatory Startup Configuration Contract

Validate effective `SYSTEMONE_MODEL_URL` first, then `SYSTEMONE_MODEL_PIN`, then the optional `SYSTEMONE_API_KEY`. Only operator-controlled user or launch configuration can approve endpoint identities and attach credentials. A project setting can select only from the approved endpoint identities and cannot attach, inherit or forward a key allocated to a different identity. A URL is absolute with an explicit HTTP(S) scheme, host, and exact endpoint path. Reject embedded credentials, query, fragment, whitespace, control characters, and path traversal. Normalize scheme, IDNA host, default port, and trailing slash once and send requests to that exact URL without appending an implicit path suffix. The endpoint identity is that canonical request URL plus the exact trimmed nonempty model pin (reject control characters). Its storage key is the SHA-256 of the length-prefixed tuple. CLI/MCP/hook/doctor outcomes and offline precedence are defined in [the interface contract](../specs/interfaces/mcp-and-cli.md#mandatory-startup-configuration-gate).

## Outbound Privacy Preflight Gate

The only HTTP encoder accepts a `PreflightedScorerRequest`. Before cache lookup or network activity, the preflight validates the typed endpoint, headers, model, state sections and candidates. It classifies every outbound field using the effective user policy for that exact endpoint identity (`[scorer.privacy."<endpoint_key>"]`). Project config can only tighten a permission. An unclassified field is a no-send failure.

| Typed input | Default and opt-in/opt-out |
|---|---|
| Destination, method, request path, model pin, media type and transport framing | Exact configured endpoint URL and model, fixed `POST`, and `application/json`. Allow only adapter-generated authority and length/framing headers derived from validated input. No ambient cookies, referrer, forwarded headers or caller header injection. Disabling the scorer disables the whole request. |
| `CurrentRequest` (current prompt or pull query) | Allow after redaction, unless `allow_current_request = false`. |
| `CatalogMetadata` (skill IDs/keys, names, descriptions and all catalog-derived question or option content) | Deny unless `allow_catalog_metadata = true`. Use generated opaque `s<decimal index>` handles for all candidate question/option IDs. Keep scoped keys and catalog mapping local. Drop a candidate if required name or nonblank runtime description does not survive policy/redaction. |
| `ProjectInstructions`, `DialogueHistory`, `ChangedPaths` (including filenames and branch names) | Deny unless the respective `allow_project_instructions`, `allow_dialogue_history`, `allow_changed_paths` is true. Opt-out removes that section. |
| `ReadSignals` (allowlisted `READ DOMAINS` tags from `TouchSet`, never raw paths) | Deny unless `allow_read_signals = true` for that endpoint under `[scorer.privacy."<endpoint_key>"]`. Packed last within remaining state budget. |
| `ProtocolLiteral` | Fixed mode tags, English templates, structural IDs, `__none__` and its text. No caller interpolation except approved fields. |
| `ProbeLiteral` | Allow fixed synthetic state and candidates only, unless `allow_doctor_probe = false`. They carry no catalog or user context and use the same typed encoder. Live user/catalog data never enters a doctor probe. |
| `EndpointCredential` | Send only the validated user-supplied key bound to this specific identity as `Authorization: Bearer …` for this exact endpoint when nonempty and `allow_auth = true` (default for verified HTTPS). `allow_auth = false` omits it. Cleartext loopback omits auth regardless of override. Reject invalid header characters. No credentials in other fields. |
| Raw skill bodies/resources, complete transcripts and all other unclassified input | Denied without an override. |

Redact all permitted untrusted text before clipping, formatting or encoding. Remove configured secrets, bearer/API tokens, `sk-*` and `ghp_*` tokens, JWT patterns, private key blocks and secret assignments. Apply the configured path-identity masking to text of any class. Reject malformed values, ambiguous provenance or residual denied material. Inspect the typed assembled fields again before encoding to catch joined secret fragments, unknown headers and unapproved substitutions. The credential has its own typed path and is never part of the general text/redaction payload. Only approved text may contribute to a state section. A request with no nonempty state, no permitted candidates or a failed policy check returns `unavailable("privacy_policy_blocked")` with zero cache use and zero HTTP sends. If the scorer had no candidates before policy evaluation, use the retrieval empty-set outcome.

Accept plaintext HTTP only for literal loopback IPs with a direct connection whose peer is loopback. All other requests require HTTPS with hostname and certificate-chain verification against platform roots. Never send an HTTP request body or header before destination/peer validation and any TLS verification. Disable automatic redirects. Reject every redirect to a different endpoint identity, even if it is independently approved. This client declines same-identity redirects too. Disable ambient proxy credentials and HTTP downgrade. An HTTPS tunnel must preserve the configured verified origin. No scorer fields go in proxy setup.

Both `noul` and `choice` chunks, every retry/fallback and each doctor probe rebuild and authorize a typed request against the current endpoint policy. A changed endpoint or policy during one logical operation aborts that operation before sending another request. Probe fixtures use synthetic `ProbeLiteral` fields for both modes, with the same auth and transport checks. A denied probe reports the same no-send outcome. Baseline replay reads frozen inputs and responses offline.

## Request Construction

### HTTP Headers & Client

```http
POST {normalized_endpoint_url} HTTP/1.1
Content-Type: application/json
Authorization: Bearer <SYSTEMONE_API_KEY>   # omitted if unset/empty
```

Use the blocking HTTP/TLS adapter with platform certificate verification and the transport restrictions above.

### State Field

- `"state"` MUST be a non-empty UTF-8 string.
- Budgeted to `max(state_max_chars, 1000)` (default `6000`):
  - `AGENT ROLE:` (included only if `allow_project_instructions = true` for endpoint; `<= 35%` + unused request share)
  - `RECENT DIALOGUE:` (included only if `allow_dialogue_history = true` for endpoint; newest-first packing, rendered oldest-to-newest, each turn `<= 600` chars)
  - `CURRENT REQUEST:` (redacted latest user prompt or query. `<= 50%`)
  - `CHANGED PATHS:` (when permitted, in the remaining budget after the other sections)
  - `READ DOMAINS:` (when `allow_read_signals = true` for endpoint, allowlisted domain tags only, packed last within remaining budget; never raw paths)
- Empty or policy-excluded sections are omitted; oversized sections use head + `" … "` + tail clipping.

## Primary Mode: Batched `noul` Questions

Up to `64` binary `noul` questions are packed per `POST /v1/systemone` request. When `|shortlist| > 64` (up to configured `shortlist_max = 128` for multi-chunk judging), chunks of `<= 64` dispatch with bounded concurrency (default `2` concurrent chunks per hook call).

### Request Payload (`noul`)

```json
{
  "model": "<SYSTEMONE_MODEL_PIN>",
  "state": "CURRENT REQUEST:\n...",
  "questions": {
    "s0": {
      "type": "noul",
      "instructions": "Does fulfilling CURRENT REQUEST require loading skill `<name>`? Scope: <description_clipped_600>. Return false for casual conversation, brief acknowledgments, or tasks outside this scope."
    }
  }
}
```

This `skill-issue`-owned English template keeps backticks around the approved skill name.

### Response Payload (`noul`)

```json
{
  "model": "<SYSTEMONE_MODEL_PIN>",
  "answers": {
    "s0": { "type": "noul", "noul": 0.91 }
  },
  "usage": { "input_tokens": 512, "output_tokens": 0 },
  "latency_ms": 420.5
}
```

Parsing rules:
- Each `answers["s<index>"].noul` must be a finite JSON number (`!is_nan && !is_infinite`).
- Use [exact half-up basis-point ingress](../specs/core/activation-and-formal-invariants.md#2-deterministic-ranking-and-tie-breaking-thm-rank-) on the numeric lexeme. Drop invalid answers individually.
- A structurally valid response with no usable entries yields a successful empty map. The hybrid aggregator counts it as a failed chunk. The replay oracle merges it as an empty map.

## Fallback Mode: `choice` + `__none__`

Scoring batches that support fallback use `choice` when `noul` returns HTTP
`{400, 404, 405, 415, 422}` (`unsupported`). Doctor probes use only the selected primitive.

- Partition candidates into groups of at most `15` skills.
- Append sentinel `"__none__"` to every group (total `<= 16` options per choice request; at least `1` skill + `"__none__"` = `2` options minimum).
- Option text: `"{name}. {description_clipped_600}"` (or `"{name}"` if empty).

### Request & Response Payload (`choice`)

```json
{
  "model": "<SYSTEMONE_MODEL_PIN>",
  "state": "...",
  "questions": {
    "skills": {
      "type": "choice",
      "instructions": "Select the skill required to fulfill CURRENT REQUEST, or __none__ if no skill applies.",
      "criteria": {
        "s0": "Skill A. Concise description up to 600 chars...",
        "__none__": "No skill is required: casual conversation, brief acknowledgment, or general task."
      }
    }
  }
}
```

### Typed `__none__` Sentinel Retention & Cross-Group Selection Semantics

Hybrid runtime retains a typed `ChoiceGroupResult` through Stage 3 activation:

```rust
struct ChoiceGroupResult {
    group_id: usize,
    none_bps: Option<i32>,          // Some(0..=10000) if finite; None if missing/non-finite
    candidates: Vec<(ScopedSkillId, i32)>,
}
```

- `choice_eligible(s, g) := g.none_bps == Some(n) && s.raw_bps > n`. Apply this hard gate to **both Required and Optional**, before pin, prerequisites and EMA for a scored candidate. Invalid or missing sentinel emits `choice_sentinel_invalid` with group index and invalidity reason and rejects that group's candidates for both tiers. A group with a valid sentinel and valid candidate values can legitimately contribute zero winners. Invalid groups count as failed groups under the hybrid aggregation rule.
- For passing candidates, use `choice_margin_bps = s.raw_bps - n` as the Stage 2 integer observation fed to EMA. Raw value, sentinel and margin are available for diagnostics. Final ranking uses EMA, as defined in the [ranking contract](../specs/core/activation-and-formal-invariants.md#2-deterministic-ranking-and-tie-breaking-thm-rank-).
- The baseline push replay (`E1`) discards `__none__` and partitions raw candidate probabilities. It bypasses this predicate and all margin processing.

## Multi-Chunk Batch Aggregation & Error Precedence

For hybrid `noul` chunks or `choice` groups, stop scheduling on a batch-fatal failure and resolve the outcomes of all started chunks before deciding. Among observed outcomes use the priority below, breaking ties by earliest chunk index.

| Priority | Outcome | Batch rule |
|---|---|---|
| 1 | Privacy/transport-policy denial | Return its typed error with no additional send. |
| 2 | `auth` | Return `unavailable("auth")`. |
| 3 | `transport` or `transient_http` | Return `unavailable("transport")`. |
| 4 | `unsupported` on `noul` | Discard all `noul` results and retry the entire set once with `choice`. On `choice`, report unsupported exhaustion. |
| 5 | `parse`, `http_shape`, successful empty maps, and invalid choice groups | Merge valid chunks/groups only if at least one is valid and strictly fewer than half failed. Mark `partial_batch`. Otherwise return `unavailable("bad_response")`. |

For baseline push replay, evaluate every recorded `noul` chunk, then raise the first exception in chunk order if any. Otherwise update the result map in chunk order, accepting successful empty maps, and reject only if the **merged** map is empty. A raised unsupported error retries the full asked set in choice mode. The [replay contract](../specs/core/retrieval-and-coherence.md#baseline-replay-oracles--promotion-gates) defines source coercion and ordering.

## Error Classification & Atomic Circuit Breaker

Classify each final HTTP outcome as follows. Process redirects with the endpoint restriction above. A protocol-level informational response followed by a final response is framing. If surfaced as the final status it falls under the catch-all.

| Outcome | Kind | Breaker action |
|---|---|---|
| Connection/DNS failure, TLS transport failure, connect/read timeout | `transport` | Trip with origin `transport` at threshold. |
| HTTP `408`, `429`, `500`, `502`, `503`, `504` | `transient_http` | Trip with origin `transport` at threshold. |
| HTTP `401`, `403` | `auth` | Trip with origin `auth` immediately. |
| HTTP `400`, `404`, `405`, `415`, `422` | `unsupported` | Full-set fallback for scoring batches that support it. A `noul` doctor probe reports `noul_unsupported` as a non-tripping reachable outcome. Unsupported exhaustion is non-tripping. |
| HTTP `200` | Parsed batch, or `parse` for invalid UTF-8/JSON, missing `answers`, or upstream error object | A valid logical batch succeeds. Parse failure is non-tripping. |
| HTTP `300`–`399`, TLS verification failure or wrong peer | `transport_policy_denied` | Refuse further sends. Release a current half-open lease back to Open with its prior origin and refreshed cooldown. |
| Any other final status (including other `2xx`, `4xx`, `5xx`, or unexpected numeric status) | `http_shape` | Non-tripping. |
| Local preflight denial | `privacy_policy_blocked` | No claim on initial denial. If policy changes after a claim, release a current half-open lease back to Open with its prior origin and refreshed cooldown. |

### Physical Per-POST Debit Admission, Cache Lookup Order, and HTTP 429 Backoff

- **Cache lookup order:** Look up the primary `noul` key in `~/.cache/skill-issue/scorer/scores.sqlite3` first. Look up a `choice` cache entry only on the authorized unsupported fallback path after fresh `choice` preflight. A `choice`-only endpoint can still incur a primary attempt.
- **Physical per-POST debit before HTTP:** Inside a short `BEGIN IMMEDIATE` transaction on `state.db`, sample trusted time clamped to the last stored clock for that scope, count committed `endpoint_debits` in `(now_ms - 60_000, now_ms]`, and admit only when every applicable finite counter (turn or operation, session, minute) is below its cap and all fences, deadline, preflight, lease, and backoff checks pass. Increment each applicable counter and insert a unique `(endpoint_key, charged_ms, operation_id, ordinal)` row before sending HTTP. Failed sends and crashes after debit are never refunded; transport never auto-retries.
- **Caller accounting & enforceable per-operation ceilings (`operation_usage.posts_sent`):**
  - **Bound push hook:** charges turn (`turn_reservations.turn_posts_sent <= max_posts_per_turn`), lifetime session (`sessions.posts_sent <= max_posts_per_session`), and rolling endpoint minute (`endpoint_debits <= max_posts_per_minute`).
  - **Bound search with verified originating turn:** shares that turn's `max_posts_per_turn`, plus lifetime session (`max_posts_per_session`) and rolling endpoint minute (`max_posts_per_minute`).
  - **Bound search without verified originating turn:** operation ceiling `operation_usage.posts_sent <= max_posts_per_turn` (default `6`), plus lifetime session (`max_posts_per_session`) and rolling endpoint minute (`max_posts_per_minute`).
  - **Unbound search (`skills lookup` / MCP search without session):** operation ceiling `operation_usage.posts_sent <= max_posts_per_turn` (default `6`), plus rolling endpoint minute (`max_posts_per_minute`), without inventing a session.
  - **`doctor` probe:** sends at most one synthetic `ProbeLiteral` POST after preflight. The default mode is `noul`. An unsupported response ends the probe with `noul_unsupported` (advisory with exit `0` if other checks passed, exit `7` with `--strict`). `--probe-mode choice` instead probes `choice` with `__none__`. Both modes skip cache reads and writes. A send debits the fixed one-POST operation ceiling and the rolling endpoint `max_posts_per_minute`. See the [CLI outcome contract](../specs/interfaces/mcp-and-cli.md#mandatory-startup-configuration-gate).
  - **Online `eval` / `eval parity`:** every live request passes through the same send gate. Each evaluated turn or case is bounded by `max_posts_per_turn`. The run uses `max_posts_per_session` as its `operation_usage.posts_sent` ceiling and shares each endpoint's rolling `max_posts_per_minute`. Before a locked live parity run, check the effective `[scorer.invocation]` caps against the [budget for both arms and warm-ups](../benchmarks/parity-protocol.md#live-invocation-budget). An insufficient cap at preflight or a cap refusal during the run returns `SCORER_UNAVAILABLE` with reason `invocation_budget`, records cap refusals separately, and leaves the run without a parity verdict. Offline replay, `status`, `load`, and `read_resource` spend zero POSTs.
  - **Retention & fork semantics:** `sessions.posts_sent` persists across compaction, cache clears, and endpoint switches. A `Fork` receives a fresh session cap (`posts_sent = 0`) while sharing endpoint minute pressure. Retiring a session preserves all still-live rolling `endpoint_debits` until they exit the 60-second window.
  - **`every-turn` and `"unlimited"` callers:** still record physical debits so parallel capped callers observe shared endpoint minute pressure.
- **Phase ceilings:** For `n` approved skills, primary costs `ceil(n / 64)` POSTs and unsupported fallback adds `ceil(n / 15)` POSTs — at most **6** POSTs for `n <= 64` or **11** POSTs for `n <= 128`. Precheck remaining room for the entire next phase before starting it, then recheck per POST. If concurrent consumption exhausts the cap mid-batch, stop scheduling, drain started sends, and discard the incomplete batch (preserving any higher-priority observed protocol error).
- **Immediate fenced HTTP 429 `Retry-After` embargo:** On a current HTTP `429`, keep the `transient_http` breaker transition and update the endpoint row's separate monotone `retry_until_ms = max(stored, now_ms + cooldown_ms, parsed_retry_after_ms)` **immediately at observation before scheduling any further sends** (never deferred until batch completion):
  - In **`closed`** state, apply the update conditioned on the admitted operation and captured `probe_epoch` (no probe owner is required in `closed`).
  - In **`half_open`** state, apply the update conditioned on the current `(probe_owner, probe_epoch)` and unexpired lease (`now_ms <= probe_lease_until_ms`).
  Parse `Retry-After` as delta seconds or absolute HTTP date; missing, past, or malformed values fall back to `cooldown_ms`; saturate overflow conservatively and emit a diagnostic. Neither successful completions nor cache clears shorten `retry_until_ms`. Never sleep, and never fall back to `choice` on HTTP `429`. Requests already admitted before observation may finish, and higher-priority `auth` errors keep their reporting precedence.

### Atomic Half-Open Probe Leasing (SQLite)

Each claim covers one **logical batch** (including all chunks and any whole-set choice fallback), so the job cannot acquire a second lease per request. Closed jobs use at most two concurrent HTTP calls. Half-open uses one at a time, up to the same logical deadline. Hold no SQLite transaction during HTTP. Default cooldown `60_000 ms`, threshold `1`, lease `10_000 ms`. The logical deadline is the earlier of the operation deadline and lease deadline, including all connects, reads, retries and fallback. No further request starts after the deadline. Recheck the fence and expiry before each serial probe send. A process paused between that check and network execution may have an outstanding request when takeover occurs. Only the current owner can publish an outcome.

Sample `now_ms = max(system_now_ms, row.updated_at_ms)` inside each write transaction with a fresh wall clock. The owner owns the inclusive boundary `now_ms == probe_lease_until_ms`. Takeover starts strictly afterward. When Open and cooling down or when a claim is held, return an error carrying `trip_origin`: `auth` gives `SCORER_AUTH_FAILED`, `transport` gives `breaker_open`. An explicit doctor probe respects the same gate.

```sql
UPDATE circuit_breaker
SET state = 'half_open',
    probe_owner = :owner_id,
    probe_lease_until_ms = :now_ms + :probe_lease_ms,
    probe_epoch = probe_epoch + 1,
    updated_at_ms = :now_ms
WHERE endpoint_key = :endpoint_key
  AND ((state = 'open' AND open_until_ms <= :now_ms)
       OR (state = 'half_open' AND probe_lease_until_ms < :now_ms));
```

Only rowcount `1` grants the claim. Choose bound outcome values below after the whole logical probe. The half-open completion is:

```sql
UPDATE circuit_breaker
SET state = :next_state,
    consecutive_fails = :next_fails,
    open_until_ms = :next_open_until_ms,
    trip_origin = :next_origin,
    last_error_kind = :error_kind,
    last_error_at_ms = CASE WHEN :error_kind IS NULL THEN last_error_at_ms ELSE :now_ms END,
    last_success_at_ms = CASE WHEN :error_kind IS NULL THEN :now_ms ELSE last_success_at_ms END,
    probe_owner = NULL,
    probe_lease_until_ms = 0,
    probe_epoch = probe_epoch + 1,
    updated_at_ms = :now_ms
WHERE endpoint_key = :endpoint_key AND state = 'half_open'
  AND probe_owner = :owner_id AND probe_epoch = :claimed_epoch
  AND :now_ms <= probe_lease_until_ms;
```

A successful batch or non-tripping reachable outcome (`noul_unsupported` from doctor, `unsupported` exhausted, `http_shape`, `parse`) closes the breaker, clears the origin and resets failure count and cooldown to `0`. Keep the diagnostic kind for non-tripping errors. A tripping failure reopens with the classified origin, increments fails, and sets `open_until_ms = now_ms + cooldown_ms`. A policy denial during a probe reopens as described above with the count unchanged. A completion with rowcount `0` discards the result, including scores and cached output.

Closed requests capture `probe_epoch` at admission. Accept completion only with `state = 'closed' AND probe_epoch = :start_epoch`. Opening increments the epoch atomically. Closed success resets the failure count, reachable non-tripping errors only update diagnostics, and policy denials leave the breaker unchanged. Publish any breaker UI delta in the same commit as the breaker update. Pre-epoch completions cannot overwrite newer health, scores or cache entries.

## Timeouts and Latency Budgets

- Foreground hook timeout: default `2.5 s` (hard floor `250 ms`).
- Pull (`search_skills`) timeout: default `3.0 s`.
- No 60-second floor is ever applied.
- Response body read is hard-capped at `1 MiB`.

## External Proxy Model for OpenRouter / Parity Testing

Because `skill-issue` forbids embedding provider-specific protocols inside the binary, evaluating parity against general LLMs (e.g., OpenRouter, vLLM) uses an **external System One shim proxy** outside `skill-issue`:

```mermaid
flowchart LR
    SI["skill-issue binary"] -->|"POST /v1/systemone (noul or choice)"| PROXY["External System One Proxy (eval/test only)"]
    PROXY -->|"Provider API (e.g. OpenRouter)"| LLM["Target Eval Model"]
```

Point `skill-issue` at the proxy with `SYSTEMONE_MODEL_URL=http://127.0.0.1:<port>` and `SYSTEMONE_MODEL_PIN=<eval-model-pin>`.
