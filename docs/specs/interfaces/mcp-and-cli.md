# Stdio MCP and CLI Interface Specification (`v0.1.0`)

One set of application use cases in `skill-issue-application` backs both `stdio MCP` and the JSON/JSONL CLI. Neither transport duplicates ranking, state-machine, or containment logic.

## Mandatory Startup Configuration Gate

Apply argument validation first. The scorer gate runs unconditionally before `skills lookup`, `eval`, `doctor`, `mcp`, or a live hook accepts operational work, regardless of `scorer.enabled` or `--offline`. The [wire contract](../../arch/systemone-protocol.md#mandatory-startup-configuration-contract) validates `SYSTEMONE_MODEL_URL`, then `SYSTEMONE_MODEL_PIN`, then any optional credential. An absent/invalid URL gives `SCORER_CONFIG_INVALID`. An absent/invalid pin gives `SCORER_MODEL_PIN_MISSING`. A malformed configured credential gives `SCORER_CONFIG_INVALID`. Setting `scorer.enabled = false` or passing `--offline` disables outbound `/v1/systemone` network calls after startup validation succeeds; it never bypasses the mandatory `SYSTEMONE_MODEL_URL` and `SYSTEMONE_MODEL_PIN` startup check. During live hook execution, configuration or transport failures fail open with an empty stdout frame, a stderr diagnostic, and exit `0`. Administrative operations and local file reads have no scorer dependency.

| Outcome | Lookup, hybrid eval and MCP search | Hook | Doctor |
|---|---|---|---|
| Invalid mandatory scorer config | CLI exit `3`. MCP startup stderr and exit `3` before any JSON-RPC. | No-op on stdout, diagnostic on stderr, exit `0`. | Exit `3`, config error code. |
| Explicit offline | Lexical ranking, reason `scorer_disabled`. | No-op on stdout, exit `0`. | Report disabled. An explicit or strict probe reports it skipped, exit `0` if other checks passed. |
| `401`/`403` or auth-origin breaker denial | `SCORER_AUTH_FAILED`, CLI exit `7`, MCP tool error. | No-op on stdout, diagnostic on stderr, exit `0`. | `SCORER_AUTH_FAILED`, exit `7` when observed or recorded in breaker denial. |
| Configured transient failure or transport-origin breaker denial | Lexical ranking with `transport` or `breaker_open` reason. | No-op on stdout, diagnostic on stderr, exit `0`. | Report probe failure. Exit `7` when strict, otherwise report degradation and exit `0`. |
| Invocation governor budget refusal ([per-operation ceilings](../../arch/systemone-protocol.md#physical-per-post-debit-admission-cache-lookup-order-and-http-429-backoff)) | `SCORER_UNAVAILABLE` with reason `invocation_budget`, CLI exit `7`, MCP tool error. | No-op on stdout, diagnostic on stderr, exit `0`. | Exit `7` on strict probe when cap prevents probing, otherwise report degradation and exit `0`. |
| `noul` unsupported (HTTP `400`, `404`, `405`, `415`, `422`) | Use one whole-set choice fallback. Apply the final classification if choice also fails. | Same scorer path. | Report `noul_unsupported` with an advisory warning and exit `0` if other checks passed. In strict mode return `SCORER_UNAVAILABLE` with reason `noul_unsupported` and exit `7`. |
| Policy denial | `PRIVACY_POLICY_BLOCKED` or `SCORER_TRANSPORT_POLICY_DENIED`, CLI exit `5`, MCP tool error. | No-op on stdout, diagnostic on stderr, exit `0`. | Exit `5` on probe policy denial. |
| Non-tripping bad response or unsupported exhaustion | `SCORER_UNAVAILABLE`, CLI exit `7`, MCP tool error. | No-op on stdout, diagnostic on stderr, exit `0`. | Exit `7` on strict probe. Otherwise report degradation and exit `0`. |

Doctor runs config validation before local checks (root, harness, DB and FTS5). A fatal local check returns its mapped exit before network work. `--strict` and an explicit `--probe-mode` each imply `--probe-scorer`. A non-probing doctor reports stored health and returns the auth error if an auth-origin breaker denial is in effect. Other optional diagnostics do not override the primary exit.

A live probe uses synthetic `ProbeLiteral` preflight and respects breaker admission and the outcome precedence above. It skips cache reads and writes and sends at most one POST, charged to the fixed one-POST operation ceiling and the endpoint's rolling `max_posts_per_minute`. The default probe mode is `noul`. On an unsupported response, doctor reports `noul_unsupported` without sending a fallback. Use `doctor --probe-mode choice` to send a single synthetic `choice` probe with the `__none__` sentinel under the same ceiling.

## Protocol Stream & Framing Isolation (Strict)

| Mode | Success carrier | Failure carrier |
|---|---|---|
| Any human CLI command in the registry except `mcp`, `hook`, `ui` | Human result on stdout. | One human error on stderr, stdout empty, mapped exit. Doctor success or degradation exit `0` uses the report carrier. |
| Any registry command that accepts `--json` | One `schema_version: "1"` JSON result line on stdout. | One versioned error envelope on stdout (including startup and argument failures). Stderr remains for logs. |
| `eval --jsonl` | One versioned object per case, then one summary, all stdout. | One terminal versioned error line on stdout, after any previously emitted case lines. No summary. |
| `mcp` | Newline-delimited JSON-RPC 2.0 on stdout. | Before serving, one versioned error line on stderr, stdout empty and mapped exit. During serving, JSON-RPC protocol errors or MCP tool errors on stdout and continue serving. Unrecoverable transport failure exits `1` with stderr diagnostic. |
| `hook <harness>` | Exactly one host JSON object on stdout, exit `0`. | Valid host no-op `{}` on stdout, stderr diagnostic, exit `0` after command dispatch. |
| `ui [--json-ready]` | With ready flag, exactly one versioned readiness line to stdout, then silent stdout. Otherwise, display launch URL on stdout once. Server logs go to stderr. | Versioned error line on stderr with ready flag, otherwise human error on stderr, mapped exit. No ready line on startup failure. After readiness, HTTP errors use their API response and server-fatal errors use stderr with exit `1`. |
| `update --background` | Detached process with no protocol stdout or hook blocking. Deferred update notices appear once per version under the [host display policy](#self-update-contract-v010). | Failures are recorded in `update/state.json`. After three consecutive failures, surface one deferred warning under the same policy. Supporting hosts show a user-only notice. Other CLI/hook hosts emit one short warning to `stderr`. Plugin-only hosts stay silent. |

Dispatch selects the mode and supported output flag before full argument validation, matching exact output flag tokens before `--`. A recognized command with a supported flag keeps its failure carrier through parsing. Unknown subcommands and unsupported output flags are usage errors on stderr, exit `2`. If a stream has already failed, no alternate success carrier is used. Exit `1` and log to stderr if writable. Strict doctor errors place the diagnostic report in `error.details.report` for machine output.

During MCP `initialize`, select the requested revision when it is `2025-03-26` or `2025-06-18`. Otherwise advertise `2025-06-18`. A client that cannot use the selected revision disconnects. Require the initialize handshake before tools. [MCP lifecycle](https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle) · [2025-06-18 changes](https://modelcontextprotocol.io/specification/2025-06-18/changelog). Successful or failed `tools/call` returns `content: [{"type":"text","text":"<serialized JSON object>"}]` and the appropriate `isError`. Add the same object as `structuredContent` only when the negotiated revision supports it (here `2025-06-18`). Do not include it on `2025-03-26`. JSON-RPC framing/dispatch errors use standard error objects independently of tool errors.

## Session Binding Rules (Harness-Namespaced & Tamper-Resistant)

The internal session key is `sha256(harness_id || 0x00 || verified_host_session_id)` backed by `UNIQUE(harness_id, host_session_id)`. Encode distinct children as typed, unambiguous host identities. Stateful writes require a verified launcher channel or the scoped capability below.

- **Issuer and proof.** A local trusted host bridge installed in the operator trust domain verifies the launched process/connection using an OS-authenticated inherited private channel or an OS-authenticated IPC peer matched to its own launch record. It obtains host session/child and worktree identities from the trusted host, validates project scope, and binds the verified session to the launch and channel. Setup registration, process names, environment strings and plain stdin are insufficient on their own.
- **Binding capability.** The bridge may issue an opaque random 256-bit `SKILL_ISSUE_SESSION_TOKEN` resolved against its private issuer registry. The record binds issuer instance, audience (`mcp`, `cli`, or trusted hook), exact launch/peer, harness, host session/child, project/worktree, scopes and expiry. Pass it only through the private launch transport to the intended process. Validate issuer lookup, bound operating-system peer, audience, exact scope, expiry and current session registry on each state-changing request and acknowledgment. Revoke on host teardown or issuer restart. Maximum lifetime is 15 minutes, renewable from the same authenticated channel. Expiration does not promote existing pending calls. Tokens are never echoed or made available to model calls. This trust boundary assumes the local operator/OS protects the issuer and channel.
- **Claims and conflicts.** MCP `initialize.params._meta.session` and CLI `--harness H --session ID` are claims/selectors. When supplied, compare all fields against independently verified binding evidence, including the independently determined project. Reject conflicts, invalid presented credentials and conflicting proofs as `SESSION_BINDING_CONFLICT`. Claims alone yield an unbound load. They cannot choose a session for persistence. With no verified binding, load/search return `session_binding: "unbound"` and omit persisted state fields. Read-only administrative `session status` uses selectors against the local operator's authorized store without granting a host binding.

**Stage and request.** Resolve the active skill through the contained handle. Stage the immutable UTF-8 bytes to serve and take a catalog snapshot for the scoped binding including the canonical file SHA-256 and sorted resource manifest. Compute `file_sha256` directly from the staged canonical bytes. The catalog fingerprint is SHA-256 of the encoded tuple `("skill-content-v1", canonical_bytes, resource_entries)`. Encode a byte string as its unsigned 64-bit big-endian length followed by those bytes. Encode the manifest as an unsigned 64-bit big-endian count followed by each length-prefixed UTF-8 relative path and its raw 32-byte SHA-256 in lexical UTF-8 path order. Reject duplicate paths. Compute from the staged bytes and snapshot manifest and compare with the active catalog record in the `RequestLoad` transaction. On mismatch return `FINGERPRINT_MISMATCH` and serve no bytes. Require the generation and scoped binding to still be current. Before serializing any bound response bytes, commit `RequestLoad` with invocation ID, channel, generation, catalog fingerprint, file digest, total bytes, full-or-window flag and deadline. If already delivered or another invocation holds the pending slot, the FSM preserves that state. The new read may be served read-only and cannot confirm under that slot.

**Receipt and confirmation.** For launcher-bound MCP/CLI sessions and verified native reads, only the trusted host bridge may acknowledge after the full canonical content field/CLI body is accepted into the model-visible context. Its authenticated receipt carries the invocation, channel, host/session, scoped key, generation, catalog fingerprint, exact delivered byte count and SHA-256 calculated over the model-visible canonical UTF-8 file. It attests successful acceptance without transformation, range, truncation or discarding. The trusted bridge must authenticate the host privately. The in-process entry point is `run_hook` with a trusted resolver supplying `HookEventEvidence` and `McpInsertion` from that callback. The harness computes the digest and byte count from the independently inserted text. Setup installs no visibility attestor. No tool, CLI option or stdin field supplies this proof. Receipt handling uses the [single FSM terminal guard](../core/session-state-machine.md#strict-verified-delivery-rule) in the committing transaction. An otherwise unbound MCP gateway carrying an active per-call `session_token` uses the separate [post-flush transmission rule](#centralized-mcp-gateway-correlation) below, which confirms complete `stdout` transport transmission rather than independent host model-context insertion.

| Host/channel | Acknowledgment semantics |
|---|---|
| Codex stdio MCP or CLI | Standard MCP responses and CLI stdout have no model-visible receipt. Accept `delivered` only from an independently verified host/bridge context-insertion receipt carrying full cryptographically verified canonical bytes. Plain CLI `PostToolUse` stdin is observational and writes no session state. |
| Antigravity stdio MCP or CLI | Apply the same independently verified host/bridge visibility receipt rule. `PreInvocation` injection/exit and plain CLI `PostToolUse` hook stdin alone provide no `delivered` acknowledgment. |
| Other verified hosts | Enable confirmation only with an adapter verified to attest actual model-visible full content. |
| Verified native read | Correlated pending reads use the same terminal guard. An unsolicited result uses the separate [native observation rule](../core/session-state-machine.md#verified-vs-unverified-native-reads-readguard). |

### Centralized MCP gateway correlation

An unbound `skill-issue mcp` process can serve multiple workspaces. It compares a claimed `initialize.params._meta.session.project_root` with the independently resolved launch project. A matching claim grants no project access. A conflict returns `SESSION_BINDING_CONFLICT`. Without a per-call `session_token`, catalog queries use only global and user-global extra roots (`project_key IS NULL`), even when the launch directory has local skills.

Session hooks mint an opaque per-generation delivery token (`^st_[0-9a-f]{32}$`) scoped to the active session and generation. Callers may pass `session_token` on `search_skills`, `load_skill`, `read_skill_resource`, and `load_skill_reference`:

- **Syntax and bound conflicts:** A malformed `session_token` returns `INVALID_ARGS`. On a launcher-bound MCP server, a token that does not match the bound session returns `SESSION_BINDING_CONFLICT`.
- **Active token on an unbound gateway:** Resolves the active session's canonical `project_root` and current `context_generation` (exposing project-scoped skills and project winners shadowing global skills) and reports `session_binding: "bound"`.
- **Stale or unknown token (fail-open):** On an unbound gateway, a post-compaction, expired, or unknown token fails open to global roots with `session_binding: "unbound"` and `session_token_stale: true`, without mutating delivery state.
- **Post-flush delivery confirmation:** For a token-bound whole-file `load_skill` call, the server stages `load_requested` before writing the JSON-RPC frame and commits terminal `delivered` (`delivered_via: "mcp"`) only after `stdout` write and flush succeed. Transport flush failure leaves the slot `load_requested` (never `delivered`). Ranged/windowed loads, `search_skills`, `read_skill_resource`, and `load_skill_reference` are strictly read-only and never mutate delivery state.

`load_skill` returns the canonical `content`, `file_sha256`, `total_bytes`, `returned_bytes`, `offset_bytes`, explicit `next_offset`, `truncated`, `session_binding` and `content_fingerprint`. Plain `skill-issue hook <harness>` parses `PostToolUse` and returns the host acknowledgment before opening the session store. It cannot start a session, stage `load_requested`, record a failure or suppress a recommendation. Prompt and lifecycle hooks have separate handling.

A trusted launcher can correlate an observed call with an existing session using the [gateway correlation rules](../core/session-state-machine.md#centralized-mcp-gateway-posttooluse-correlation). It must authenticate the originating generation, worktree, tool ID and timestamp independently. A verified request can stage a pending gateway load. Only a matching context-insertion receipt and verified full bytes allow `delivered_via: "mcp"`. No shipped CLI hook makes that attestation.

Without an active per-call `session_token` or trusted host receipt, a local read, JSON-RPC response, pipe write/flush, tool exit status or confirmation from an untrusted caller does not attest delivery. On an otherwise unbound MCP gateway, active per-call `session_token` post-flush confirmation records `delivered` only to attest complete JSON-RPC `stdout` transport transmission (not independent host model-context insertion); launcher-bound sessions without token confirmation still require a trusted host visibility receipt to move past `load_requested`, and authenticated partial/failure or expiry makes the slot `unknown`. Broken or discarded streams, host truncation, and unacknowledged full responses cannot newly enter `delivered`. Read `skill_status` or `session status` for the committed session state.

## Stdio MCP Tool Contracts

### Primary Tools

Input schemas use JSON Schema Draft 2020-12.

| Tool Name | Purpose | Mutates Delivery State? |
|---|---|---|
| `search_skills` | Compact ranked lookup via shared scoped FTS5 + `/v1/systemone` pipeline (no full descriptions dump). | No |
| `load_skill` | Returns verbatim canonical `SKILL.md` (with `version` & `provenance`), fingerprint, and resource manifest. | Bound mode only: pending load. Verified host receipt can confirm full delivery. |
| `read_skill_resource` | Reads a contained file, byte/line chunk, or markdown heading section from a single skill directory. | No (telemetry only; partial/resource reads never mark `SKILL.md` `delivered`) |
| `skill_status` | Reports index health, bound session delivery states, scorer health, circuit breaker, and degradation reasons. | No |

### Compatibility Tool Aliases

Enabled via `compat_tool_aliases = true` in the centralized user config (`~/.config/skill-issue/config.toml`, default `true`):

| Alias | Delegates To | Exact Transform Rules |
|---|---|---|
| `list_skills` | Scoped catalog summary | Returns `{count, skills: [{skill_id, skill_key, keywords}]}` (no descriptions dump; `skill_key` mirrors `skill_id`). |
| `search_skill` | `search_skills` | Accepts `(query, limit?)`; maps `results[].skill_id` -> `skill_key`, omits `skill-issue`-only extra fields unless `compat_extended_fields = true`, emits `{query, count, results}` (plus `ranker` only when `expose_ranker = true`). |
| `load_skill` (`skill_key` param) | `load_skill` | Accepts `skill_key` as legacy alias for `skill_id`; if both `skill_id` and `skill_key` are supplied and differ, rejects with `INVALID_ARGS`. |
| `load_skill_reference` | `read_skill_resource` | Accepts `(skill_key, section?, session_token?)`; extracts matching `H1`..`H6` heading from `references/*.md` (falling back to concatenated `references/*.md` when no heading matches, with explicit `fallback_full_references: true` and `truncated` flag), returning `{skill_key, section, references_md, version, fallback_full_references, truncated}` plus session-binding metadata when `session_token` is supplied. |

### 1. `search_skills`

**Input schema:**
```json
{
  "type": "object",
  "required": ["query"],
  "properties": {
    "query": { "type": "string", "minLength": 1 },
    "limit": { "type": "integer", "minimum": 1, "maximum": 25, "default": 10 },
    "include_delivered": { "type": "boolean", "default": true },
    "session_token": { "type": "string", "pattern": "^st_[0-9a-f]{32}$" }
  },
  "additionalProperties": false
}
```
*(No arbitrary caller `session_id` override accepted. Initialize metadata is checked as a claim against the verified binding. `include_delivered` defaults to true and applies before shortlisting and at final selection.)*

**Output payload (bound mode):**
```json
{
  "schema_version": "1",
  "query": "format docx tables",
  "count": 1,
  "ranker": "systemone",
  "method": "noul",
  "degraded_reason": null,
  "session_binding": "bound",
  "results": [
    {
      "scope_root_id": "global",
      "skill_id": "docx-ooxml",
      "name": "docx-ooxml",
      "description": "Create and edit Word .docx files via OOXML...",
      "version": "1.2.0",
      "score_bps": 9100,
      "tier": "required",
      "keywords": ["docx", "word"],
      "content_fingerprint": "sha256:...",
      "token_estimate": 1420,
      "delivery_state": "recommended",
      "resource_count": 3
    }
  ]
}
```
*(In unbound mode, `delivery_state` is omitted from every result item.)*

### 2. `load_skill`

Key resolution follows a deterministic order: try exact trimmed `skill_id` first; on miss, try casefolded `skill_id`, unique casefolded display `name`, or `<stem>-agent` suffix.

**Input schema:**
```json
{
  "type": "object",
  "properties": {
    "skill_id": { "type": "string", "minLength": 1 },
    "skill_key": { "type": "string", "minLength": 1 },
    "session_token": { "type": "string", "pattern": "^st_[0-9a-f]{32}$" },
    "offset_bytes": { "type": "integer", "minimum": 0, "default": 0 },
    "max_bytes": { "type": "integer", "minimum": 1024, "maximum": 262144 },
    "expected_fingerprint": { "type": "string", "pattern": "^sha256:[0-9a-f]{64}$" }
  },
  "if": { "required": ["offset_bytes"], "properties": { "offset_bytes": { "minimum": 1 } } },
  "then": { "required": ["expected_fingerprint"] },
  "anyOf": [
    { "required": ["skill_id"] },
    { "required": ["skill_key"] }
  ],
  "additionalProperties": false
}
```

When both aliases are supplied they must be identical strings before resolution. Differing values give `INVALID_ARGS`.

**Output payload (bound mode, whole file staged and served):**
```json
{
  "schema_version": "1",
  "scope_root_id": "global",
  "skill_id": "docx-ooxml",
  "name": "docx-ooxml",
  "description": "Create and edit Word .docx files via OOXML...",
  "version": "1.2.0",
  "provenance": {
    "scope_kind": "global",
    "root_path": "/Users/example/.agents",
    "rel_path": "skills/docx-ooxml/SKILL.md",
    "shadowed_scope_root_ids": []
  },
  "content": "---\nname: docx-ooxml\n...\n",
  "content_fingerprint": "sha256:...",
  "file_sha256": "sha256:...",
  "invocation_id": "req-42",
  "total_bytes": 5680,
  "offset_bytes": 0,
  "returned_bytes": 5680,
  "next_offset": null,
  "token_estimate": 1420,
  "truncated": false,
  "delivery_state": "load_requested",
  "session_binding": "bound",
  "context_generation": 1,
  "resources": [
    { "rel_path": "references/tables.md", "kind": "reference", "bytes": 4120, "sha256": "..." }
  ]
}
```

#### Over-Limit / Verbatim Full-Delivery Reconciliation

- Stage UTF-8 bytes without newline conversion. Default single-response cap is `262144` bytes. A request that omits both offset and max-byte selectors can be receipt-eligible if the entire file fits.
- Any explicit byte-window selector or oversized-file fragment is a window for delivery purposes. On offset `> 0` require `expected_fingerprint` from the initial response. Reject missing pins under schema validation and a different active fingerprint with `FINGERPRINT_MISMATCH`. If supplied at offset `0`, check it there too. Stage and hash each read against the same pinned snapshot fingerprint.
- An offset must be within `0..=total_bytes` and start at a UTF-8 scalar boundary. Reject an out-of-range or interior-byte offset with `INVALID_ARGS`. Pick the largest UTF-8 boundary at or below `min(offset + cap, total_bytes)`. Report `returned_bytes` exactly and `next_offset = null` at EOF (including an empty read at EOF). Otherwise use the end offset. `truncated` is true when the response omits bytes before or after its window. Concatenating windows is supported for lossless reading. No windowed invocation or set of chunks can confirm delivery.
- Unbound responses omit `delivery_state`, `delivered_via`, `context_generation` and any bound invocation ID.

### 3. `read_skill_resource`

**Input schema:**
```json
{
  "type": "object",
  "required": ["skill_id"],
  "properties": {
    "skill_id": { "type": "string", "minLength": 1 },
    "path": { "type": "string", "minLength": 1 },
    "section": { "type": "string", "minLength": 1 },
    "session_token": { "type": "string", "pattern": "^st_[0-9a-f]{32}$" },
    "offset_bytes": { "type": "integer", "minimum": 0, "default": 0 },
    "max_bytes": { "type": "integer", "minimum": 1024, "maximum": 131072 },
    "expected_fingerprint": { "type": "string", "pattern": "^sha256:[0-9a-f]{64}$" }
  },
  "if": { "required": ["offset_bytes"], "properties": { "offset_bytes": { "minimum": 1 } } },
  "then": { "required": ["expected_fingerprint"] },
  "additionalProperties": false
}
```

- **Containment:** `path` is opened via TOCTOU-safe handle-bound resolution strictly inside **that single skill's canonical directory** (`THM-PATH-01`..`THM-PATH-04`). Absolute paths, `\0`, `..` escapes, and symlink escapes return `PATH_TRAVERSAL` / `SYMLINK_ESCAPE` / `SYMLINK_LOOP` / `DEPTH_EXCEEDED`.
- **Ambiguous reference resolution (when `section` is given without `path`):**
  1. Search `references/*.md` sorted lexicographically by `rel_path`.
  2. Prefer exact case-insensitive heading match over substring match.
  3. If **multiple** reference files match the same heading identically, return `AMBIGUOUS_RESOURCE` with `candidates: [rel_path, ...]` instead of guessing arbitrarily (caller re-invokes with explicit `path`).
  4. If zero headings match, return `RESOURCE_NOT_FOUND` (only the compatibility alias `load_skill_reference` falls back to concatenated `references/*.md`).
- For a continuation, repeat the resource path/section selector and its `expected_fingerprint` from the initial response. Bind the resource fingerprint to its scoped catalog fingerprint, normalized selector and exact selected resource bytes using the catalog's length-prefixed encoding. Stage through the verified resource handle and reject stale fingerprints before returning bytes. A UTF-8 resource uses the same range, scalar-boundary and EOF `next_offset` rules as `load_skill` (default cap `131072` bytes). Binary assets use byte boundaries and base64 output. No resource window or full resource read affects delivery.
- Scripts under `scripts/` are readable strictly as plain text when explicitly requested and are **never** executed.

### 4. `skill_status`

**Input schema:** `{"type": "object", "properties": {}, "additionalProperties": false}` (uses active bound session if present; reports `session_binding: "unbound"` otherwise with no persisted `skills[]` claims).

**Output payload:** includes `schema_version`, `library_root` (`~/.agents`), `scoped_roots[]`, `indexed_skills`, `issue_count`, `scorer` (`configured`, `endpoint_host`, `model_pin`, `circuit_breaker`, `last_error_kind`, `privacy_allowlist`), `session` (only when bound), and `degraded_reasons[]`.

## CLI Command Surface (Canonical Cross-Doc Registry)

All docs reference this exact command and flag surface:

| Group | Command | Purpose |
|---|---|---|
| **Setup** | `skill-issue setup <harness> [--scope user\|project] [--dry-run \| --plan \| --apply --plan-id <id> --expect-sha256 <hex\|absent>] [--confirm-maintenance]` | Idempotently registers hook + MCP entries (`THM-PATCH-01`..`05`); reports `DIVERGENT_SKILL_ROOT`. |
| | `skill-issue uninstall <harness> [--dry-run \| --plan \| --apply --plan-id <id> --expect-sha256 <hex>] [--confirm-maintenance]` | Removes only `skill-issue`-owned entries; restores absent parent containers cleanly via provenance. |
| | `skill-issue doctor [--json] [--strict] [--probe-scorer] [--probe-mode noul\|choice]` | Checks `~/.agents`, divergent harness roots, DB/WAL/FTS5, validation issues, `SYSTEMONE_MODEL_URL`, `SYSTEMONE_MODEL_PIN`, privacy policy, and harness configs. Exit `3` on missing/invalid scorer config. Probes and outcomes follow the startup gate above. |
| **Runtime** | `skill-issue hook <harness>` | Reads host event JSON on stdin, emits host hook JSON on stdout. Fail-open (exit `0`). |
| | `skill-issue mcp` | Starts stdio JSON-RPC 2.0 MCP server (refuses startup exit `3` if scorer config invalid unless explicitly disabled). |
| | `skill-issue ui [--port <port>] [--open] [--json-ready]` | Starts loopback-only authenticated observability & control UI (`127.0.0.1`). |
| **Index** | `skill-issue index refresh [--full]` | Incrementally (or fully) re-indexes `~/.agents` + scoped roots into SQLite + FTS5. |
| | `skill-issue index status [--json]` | Reports root/skill counts, last refresh, DB size, and cache stats. |
| **Library** | `skill-issue library isolate [--dry-run \| --plan \| --apply --plan-id <id> --expect-sha256 <hex\|absent>] [--confirm-maintenance]` | Explicit reversible opt-out of native harness leaf-skill discovery (durable manifest saved). |
| | `skill-issue library restore --backup-id <id> [--confirm-maintenance]` | Reverses `library isolate` from the selected durable backup in `~/.local/share/skill-issue/backups/setup/`. |
| **Cache** | `skill-issue cache clear [--mutants\|--scorer\|--project-ctx\|--all]` | Clears disposable `~/.cache/skill-issue` subtrees. Preserves `update/`, its lifecycle lock, durable backups, and `state.db`. |
| **Skills** | `skill-issue skills lookup <query> [--limit N] [--offline] [--include-delivered[=true\|false]] [--harness H --session ID] [--json]` | Same use case as MCP `search_skills`. Default or bare flag is true. Use explicit false to exclude delivered bindings. |
| | `skill-issue skills load <skill_id> [--offset-bytes N] [--max-bytes N] [--expected-fingerprint F] [--harness H --session ID] [--json]` | Same use case as MCP `load_skill`. A verified receipt is required for `delivered_via = "cli"`. |
| | `skill-issue skills resource <skill_id> [--path P] [--section S] [--offset-bytes N] [--max-bytes N] [--expected-fingerprint F] [--json]` | Same use case as MCP `read_skill_resource`. |
| | `skill-issue skills validate [--json]` | Lists `skill_issues` across all registered roots. |
| | `skill-issue skills repair --root <root_id> --skill <skill_id> (--plan \| --apply --plan-id <id> --expect-sha256 <hex> \| --rollback [--backup-id <id>]) [--confirm-maintenance]` | Apply and rollback use the shared target/plan/backup selectors and guard. A maintenance-confirmed rollback requires the explicit backup ID. |
| **Backups** | `skill-issue backups prune` | Remove eligible durable revisions under the retention policy. |
| **Session** | `skill-issue session status [--harness H --session ID \| --all] [--json]` | Inspects harness-namespaced session FSM states and token estimates. |
| | `skill-issue session prune [--older-than-days N]` | Prunes expired unpinned sessions, verdicts, and processed events (advancing the inclusive watermark and preserving tombstones). |
| **Eval** | `skill-issue eval --cases <path> --mode <baseline_push\|baseline_search\|hybrid> [--offline] [--jsonl]` | Runs deterministic replay suite reporting Recall@K, Precision@K, abstention, latency p50/p95, and total end-to-end token cost. Online eval uses the shared send gate and `operation_usage` debit ceiling. |
| **Update** | `skill-issue update [--check \| --background]` | Checks `izevg/skill_issue` releases over HTTPS. By default, verifies `SHA256SUMS`, runs a `--version` smoke check, and replaces the binary by atomic rename on Unix or by a rollback-capable two-step `.exe.old` swap on Windows. `--check` reports only. `--background` runs detached on `SessionStart` with no protocol `stdout`. |

When `setup`, `uninstall`, or `library isolate` returns exit `6` with `GUARDED_WRITE_REQUIRED`, repeat the same target selection with `--plan`. Review the pre-image and post-image, then pass the plan ID and `--expect-sha256` with `--apply` and `--confirm-maintenance` during the confirmed maintenance window. Use the planned pre-image SHA-256 for an existing file. For `setup` or `library isolate`, use `--expect-sha256 absent` when the plan records an absent pre-image and creates the harness config file. Apply verifies under the guard that the target entry is still absent before creating the file. If an entry has appeared, return `PRE_IMAGE_MISMATCH` without replacing it. To retry `library restore` after the same error, review the selected backup's images and repeat with the same `--backup-id <id>` and `--confirm-maintenance`. All writes follow the [guarded replacement](../core/activation-and-formal-invariants.md#guarded-replacement) contract.

## Deterministic Exit Codes

| Code | Meaning |
|---|---|
| `0` | Success (also used by `hook` in fail-open degradation) |
| `1` | General runtime or I/O failure (`INTERNAL_ERROR`) |
| `2` | Invalid CLI usage / argument validation error (`INVALID_ARGS`) |
| `3` | Mandatory configuration missing or invalid (`SCORER_CONFIG_INVALID`, `SCORER_MODEL_PIN_MISSING`) |
| `4` | Skill, resource, or backup not found (`SKILL_NOT_FOUND`, `RESOURCE_NOT_FOUND`, `BACKUP_NOT_FOUND`) |
| `5` | Security, privacy or containment violation (`PATH_TRAVERSAL`, `SYMLINK_ESCAPE`, `SYMLINK_LOOP`, `DEPTH_EXCEEDED`, `PERMISSION_DENIED`, `PRIVACY_POLICY_BLOCKED`, `SCORER_TRANSPORT_POLICY_DENIED`) |
| `6` | Validation, parse or guarded-write failure (`INVALID_FRONTMATTER`, `CONFIG_PARSE_FAILED`, `PRE_IMAGE_MISMATCH`, `POST_IMAGE_MISMATCH`, `FINGERPRINT_MISMATCH`, `GUARDED_WRITE_REQUIRED`, `INVALID_FILE_TYPE`) |
| `7` | Scorer authentication failure or required scorer unavailable (`SCORER_UNAVAILABLE`, `SCORER_AUTH_FAILED`) |
| `8` | Storage lock contention or corrupt DB (`STORE_BUSY`, `STORE_CORRUPT`) |
| `9` | Session binding conflict or ambiguous resource (`SESSION_BINDING_CONFLICT`, `AMBIGUOUS_RESOURCE`) |

## Machine-Readable Versioned Errors

```json
{
  "schema_version": "1",
  "error": {
    "code": "PATH_TRAVERSAL",
    "message": "Resource path escapes skill directory",
    "retryable": false,
    "details": {
      "skill_id": "docx-ooxml",
      "requested_path": "../../etc/passwd"
    }
  }
}
```

Use the codes in the exit table. Map the containment outcome `BrokenTarget` to the applicable skill/resource not-found code and `IoError` to the runtime I/O envelope. A CLI parse failure without an assigned mode uses the human `INVALID_ARGS` carrier.

Secrets (`SYSTEMONE_API_KEY`, Bearer tokens, UI capability tokens) are never echoed in error payloads.

## Self-Update Contract (`v0.1.0+`)

- **Commands:**
  - `skill-issue update` — checks now and installs a strictly newer stable release. Both `update` and `update --check` bypass the 24h/1h throttle and `[update] auto = false`, while honoring full opt-out (`SKILL_ISSUE_NO_UPDATE=1` or `[update] check = false`). Exit `0` when up to date or updated; exit `1` on failure with diagnostic on `stderr`.
  - `skill-issue update --check` — checks now and reports whether a newer stable release exists without installing (same opt-out and throttle/auto bypass rules as `update`). Exit `0` when up to date or update available; exit `1` on failure.
  - `skill-issue update --background` — detached non-blocking check/install spawned on `SessionStart` with no protocol `stdout`. Records a deferred update notice once per version in `~/.cache/skill-issue/update/state.json` and one deferred warning after three consecutive check failures. On a later session start, supporting hosts (such as Claude Code) show a user-only notice, which stays out of model context. Other CLI/hook hosts print one short line to `stderr`. Plugin-only hosts stay silent. Clear the pending notice after display.
- **Throttle & lock.** Background runs check at most once per `24 hours` (`1 hour` after a failed check). All updater commands serialize through `~/.cache/skill-issue/update/update.lock` under the [updater lifecycle lock](../../arch/storage-and-cache.md#updater-state-and-removal). Ordinary cache clears, including scorer and context cleanup, leave both `update/state.json` and `update.lock` untouched. Manual reset or uninstall must acquire exclusive lifecycle access for the entire removal. It refuses removal while `update`, `update --check`, or `update --background` holds updater access and prevents new starts from opening or recreating `update/` until removal ends.
- **Source & fixed URL construction:** checks only `https://api.github.com/repos/izevg/skill_issue/releases/latest` (drafts and prereleases ignored). Download URLs are built strictly from the validated release tag `v<version>` and the compiled-in fixed target archive name or literal `SHA256SUMS`: `https://github.com/izevg/skill_issue/releases/download/v<version>/<fixed-asset-name>`. API-supplied `browser_download_url` or asset URLs are never followed. HTTPS only (including redirects), system certificate store, honors `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`/`NO_PROXY`, `5 s` connect / `60 s` request timeout. Any local test override exists strictly in debug builds and is compiled out of release binaries. No credentials or telemetry (only `skill-issue/<version>` user agent).
- **Release archives (6 targets):** `skill-issue-<ver>-x86_64-unknown-linux-musl.tar.gz`, `skill-issue-<ver>-aarch64-unknown-linux-musl.tar.gz`, `skill-issue-<ver>-x86_64-apple-darwin.tar.gz`, `skill-issue-<ver>-aarch64-apple-darwin.tar.gz`, `skill-issue-<ver>-x86_64-pc-windows-msvc.zip`, `skill-issue-<ver>-aarch64-pc-windows-msvc.zip`.
- **Verification, trust boundary & replacement:** verifies archive SHA-256 against `SHA256SUMS` from the same release before in-memory extraction of only the executable (never archive paths). Because `SHA256SUMS` comes from the same release, it detects corrupted or truncated downloads, not a compromised release; GitHub Artifact Attestations (`gh attestation verify`) provide separate manual build-provenance verification and are not run automatically by self-update. Runs a `--version` smoke check expecting the exact new version before replacing: Unix (Linux/macOS) performs an atomic same-filesystem rename; Windows performs a two-step rollback-capable rename (`skill-issue.exe` -> `skill-issue.exe.old`, moves the new binary in, restores `.old` on failure, and removes `.old` on a subsequent run).
- **Automatic refusal:** refuses self-update on `0.0.0` dev builds, package-manager paths (`~/.cargo/bin`, Homebrew, mise, Nix), non-writable install directories, and unsupported targets.
- **Global-only opt-out (never per-project):** `SKILL_ISSUE_NO_UPDATE=1` (any value except empty, `0`, `false`, `no`, `off`; overrides config) and `[update] check = false` in `~/.config/skill-issue/config.toml` (`%APPDATA%\skill-issue\config.toml`) disable **all** checks and installs (including manual commands). By contrast, `[update] auto = false` keeps background version checks active and prints a once-per-new-version notice (`skill-issue <ver> is available; run skill-issue update to install it`) without installing automatically.
