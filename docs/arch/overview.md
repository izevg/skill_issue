# Architecture Overview

`skill-issue` is a single-binary, stateful Rust runtime for dynamic skill discovery, relevance scoring, session-scoped recommendation, and controlled delivery across multiple AI coding agent harnesses. It replaces static full-catalog prompt exposure with a shared push (hooks) and pull (stdio MCP and CLI) architecture backed by one canonical global skill library (`~/.agents`).

The crate layout, strict inward dependency rules, fail-open hook philosophy, and install-time config patching are modeled on the local `hookah` architecture (`crates/domain`, `crates/application`, `crates/adapters`, `crates/harness`, `crates/setup`, `crates/cli`), adapted to the dynamic skills domain without copying `hookah`'s static-analysis crate (`hookah-slop`).

## Design Principles

1. **One authoritative runtime and catalog.** Push hooks and pull tools (`stdio MCP` and `CLI`) call the same application use cases, the same scoped skill registry, the same context builder, and the same SQLite session delivery ledger.
2. **DDD + Clean + Hexagonal boundaries.** Pure domain rules live in `skill-issue-domain` with zero I/O, zero `serde`, and zero `async fn` (no async runtime). Use cases and ports live in `skill-issue-application`. All filesystem, SQLite, HTTP, process, and harness wire formats sit at the edges.
3. **Single semantic scoring protocol with mandatory explicit config.** Semantic judging speaks only `POST {SYSTEMONE_MODEL_URL}/v1/systemone` with mandatory explicit `SYSTEMONE_MODEL_URL` and `SYSTEMONE_MODEL_PIN`. There are no hardcoded endpoints, no implicit fallback providers, no missing-config fallback to lexical search, and no embedded vector database in `v0.1.0`.
4. **Fail-open on the live hook path.** On a live hook invocation, misconfiguration, timeout, unreachable System One endpoint, malformed hook payload, or locked/corrupt cache never blocks or crashes the host agent.
5. **No always-on daemon required.** Short-lived hook invocations and long-lived `stdio MCP` processes share state safely through SQLite WAL mode with bounded busy timeouts and disposable caches under `~/.cache/skill-issue`.
6. **Zero `unsafe` and explicit error handling.** Following `hookah`'s `[workspace.lints]`, the workspace enforces `unsafe_code = "forbid"`, `clippy::unwrap_used = "deny"`, and `clippy::expect_used = "deny"`.

## Workspace Crate Topology

| Crate | Layer | Responsibility | Allowed Dependencies |
|---|---|---|---|
| `skill-issue-domain` | Domain (pure) | Entities, value objects, session delivery state machine, `InvocationGovernor`, `ReadGuard`, `TouchSet`, activation policy, hysteresis, tie-breaking, circuit breaker state, canonical path/containment rules, budget types, typed domain errors. No I/O, no `serde`, no `async fn` / async runtime. | None (std only) |
| `skill-issue-application` | Application (ports & use cases) | Orchestrates `HandleHookEvent`, `SearchSkills`, `LoadSkill`, `ReadSkillResource`, `GetSkillStatus`, `IndexLibrary`, `ValidateAndRepairLibrary`, `EvalReplay`, `RunDoctor`, `ManageSetup`, and `UiControl`. Defines port traits (`SkillRegistryPort`, `SessionStorePort`, `ScorerPort`, `ProjectContextPort`, `CachePort`, `ClockPort`, `ConfigPatchPort`, `BackupStorePort`). | `skill-issue-domain` |
| `skill-issue-adapters` | Driven adapters | SQLite WAL + FTS5 storage, durable rollback backup store (`~/.local/share/skill-issue/backups/`), filesystem scanner and Agent Skills (`SKILL.md`) parser/validator, handle-bound symlink-safe resource reader, content-addressed cache (`~/.cache/skill-issue`, including `mutants/`), git/worktree/project context collector (`AGENTS.md`, `README.md`), blocking HTTP `/v1/systemone` client (mirroring `hookah`'s `ureq` choice with `platform-verifier`), local UI HTTP/JSON/SSE server adapter, JSONL telemetry sink. | `skill-issue-domain`, `skill-issue-application` |
| `skill-issue-harness` | Driving adapters (runtime) | Per-harness hook payload parsers and response renderers (`hooks/`: Codex CLI, Antigravity CLI, Claude Code, Cursor, etc.; `plugins/`: Orca, T3 Code, VS Code/Cursor companions), plus normalized lifecycle event envelopes. No business logic and no config file editing. | `skill-issue-domain`, `skill-issue-application` |
| `skill-issue-setup` | Driven adapter (install-time) | Pure format-preserving config mergers (`json`, `toml_edit`, plugin manifests), guarded replacement and durable backup/rollback planner, divergent discovery-root detection, and idempotent `setup` / `uninstall` / `doctor` routines. Isolated from hook-time crates so heavy config parsers never load on hook invocations (matching `hookah-setup`). | `skill-issue-domain`, `skill-issue-application`, `skill-issue-harness` |
| `skill-issue-cli` | Composition root & binary | Single binary `skill-issue`. Parses CLI arguments, loads centralized user `config.toml` (with tightening-only `[projects."<canonical_repo_path>"]` overrides), enforces mandatory `SYSTEMONE_MODEL_URL` and `SYSTEMONE_MODEL_PIN` before operational CLI/MCP startup, wires concrete adapters into `Ports`, runs CLI / stdio MCP / hook / local UI modes, and enforces stdout/stderr stream isolation. | All five library crates |

### Dependency DAG

Dependencies point strictly inward toward `skill-issue-domain`. No cycles are permitted.

```mermaid
flowchart TD
    CLI["skill-issue-cli (composition root)"]
    SETUP["skill-issue-setup (install-time patching)"]
    HARNESS["skill-issue-harness (hook & plugin adapters)"]
    ADAPTERS["skill-issue-adapters (SQLite, FS, HTTP, cache)"]
    APP["skill-issue-application (use cases & ports)"]
    DOMAIN["skill-issue-domain (pure sync rules & FSM)"]

    CLI --> SETUP
    CLI --> HARNESS
    CLI --> ADAPTERS
    CLI --> APP
    CLI --> DOMAIN

    SETUP --> HARNESS
    SETUP --> APP
    SETUP --> DOMAIN

    HARNESS --> APP
    HARNESS --> DOMAIN

    ADAPTERS --> APP
    ADAPTERS --> DOMAIN

    APP --> DOMAIN
```

### Alignment With `hookah`

| `hookah` Reference | `skill-issue` Equivalent | Adaptation Note |
|---|---|---|
| `hookah-domain` (`error.rs`, `path.rs`, `status.rs`) | `skill-issue-domain` | Adds session delivery FSM, verdict/ranking types, hysteresis, circuit breaker, library governance rules. Remains synchronous, pure, and `serde`-free. |
| `hookah-application` (ports + use cases) | `skill-issue-application` | Replaces lint/test/slop ports with skill index, session store, scorer, project context, durable backup, and UI control ports. |
| `hookah-slop` | Omitted | Static code analysis belongs to `hookah`, not `skill-issue`. |
| `hookah-adapters` (`ureq`, `sha2`, `dunce`, `toml_edit`, cache codecs) | `skill-issue-adapters` | Adds SQLite WAL + FTS5 (`rusqlite`), `SKILL.md` frontmatter parser, and `/v1/systemone` client. Uses blocking HTTP with platform certificate verification and handle-based filesystem resolution. |
| `hookah-harness` (`hooks/`, `plugins/`) | `skill-issue-harness` | Keeps `hooks/` and `plugins/` split; maps session start, prompt submit, compaction, and tool events into normalized skill lifecycle events. |
| `hookah-setup` (pure `old -> new` merge, `preserve_order`, `toml_edit`) | `skill-issue-setup` | Reuses idempotent merge and backup/rollback rules with per-harness ownership and parent-container provenance; never mutates unrelated hooks owned by `hookah`, Orca, or user configs. |
| `hookah` (`crates/cli/src/wiring.rs`, `render.rs`, `args.rs`) | `skill-issue-cli` | Adds `mcp` stdio JSON-RPC server mode and `ui` loopback observability server mode. |
| Edition 2024, `resolver = "3"`, `unsafe_code = "forbid"`, `unwrap_used = "deny"` | Identical workspace policy | Preserves cross-platform portability (macOS primary, Linux/Windows compile targets). |

## Runtime Component Flow

```mermaid
flowchart LR
    H["Harness Hooks (Codex / AGY / others)"] --> E["Normalized Lifecycle Event"]
    E --> APP["skill-issue-application"]
    MCP["Stdio MCP Server"] --> APP
    CLICMD["CLI JSON / JSONL"] --> APP
    UI["Companion UI Server (127.0.0.1)"] --> APP

    APP --> CTX["Project + Dialogue Context Builder"]
    APP --> IDX["SQLite WAL + FTS5 Registry"]
    APP --> SCORE["System One Client (/v1/systemone)"]
    APP --> FSM["Session Delivery State Machine"]
    CTX --> CACHE["Disposable Cache (~/.cache/skill-issue)"]
    APP --> BACKUP["Durable Backups (~/.local/share/skill-issue/backups)"]
    IDX --> FS["Canonical Global Library (~/.agents)"]
    FSM --> IDX
```

## Binary Modes and Startup Contracts

The single `skill-issue` executable supports four operational modes plus administrative commands (full contract in [`../specs/interfaces/mcp-and-cli.md`](../specs/interfaces/mcp-and-cli.md)):

| Mode | Command | Process Lifetime | Stream Discipline |
|---|---|---|---|
| **CLI** | `skill-issue <subcommand>` (`setup`, `uninstall`, `doctor`, `index`, `skills`, `session`, `cache`, `library`, `backups`, `eval`) | Short-lived, one invocation per command | Structured JSON or JSONL on stdout when requested. Diagnostics on stderr |
| **Hook receiver** | `skill-issue hook <harness>` | Short-lived, invoked synchronously by host harness | Harness-specific JSON response on stdout (empty or `{}` no-op per host); zero stray logs on stdout |
| **Stdio MCP** | `skill-issue mcp` | Long-lived for the duration of a host session | Strictly JSON-RPC 2.0 on stdout; structured logs on stderr only |
| **Local UI server** | `skill-issue ui` | Long-lived while user observes/controls sessions | Ready JSON line on stdout (with `--json-ready`); server logs on stderr |

### Harness Hook Contract (Codex CLI & Antigravity CLI)

The fixture targets are Codex CLI `0.180.0` and Antigravity CLI `1.6.4`. This section pins the accepted wire shapes. Release qualification runs the matching binary and verifies the host injection boundary before enabling live push for that build. An unseen build or a route without verified host provenance, generation or immutable replay evidence uses `{}` on stdout, exit `0`. The [session interface](../specs/interfaces/mcp-and-cli.md#session-binding-rules-harness-namespaced--tamper-resistant) specifies the trusted bridge. Wire JSON carries claims and IDs. The bridge supplies the authenticated context and immutable time separately. [Codex hooks](https://learn.chatgpt.com/docs/hooks) · [Antigravity plugins](https://antigravity.google/docs/plugins/?tab=cli).

**Codex prompt and push.** `UserPromptSubmit` uses `turn_id` for the host turn and derives the typed event identity from `(verified_session, generation, UserPromptSubmit, turn_id)`. For a verified root session the following input normalizes to a push turn for `("codex", root("thr-1"))` and `turn-42`. If the final frame is the compact one shown, the hook emits the following response at exit `0`.

```json
{"session_id":"thr-1","turn_id":"turn-42","transcript_path":null,"cwd":"/w","hook_event_name":"UserPromptSubmit","model":"example","permission_mode":"default","prompt":"Format the table"}
```

```json
{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"Load with load_skill(\"docx-ooxml\").\n"}}
```

**Codex tool and subagent IDs.** The common `session_id` in a subagent hook names its parent. For a verified `SubagentStart` with `session_id: "thr-1"`, `turn_id: "turn-42"`, `agent_id: "agent-7"` and `agent_type: "worker"`, the typed identity is `("codex", child("thr-1", "agent-7"))`. The verified start maps to `Fork` from the root to that child. Associate later child events only with the matching verified `agent_id` and launch. A payload with parent ID alone and unverified root/child status is unbound. The following `PostToolUse` maps to observation of invocation `call-17` on that child, keyed by `(child, gen, PostToolUse, turn_id, tool_use_id)`. The output here is `{}`. The tool result supplies no full model-visible receipt.

```json
{"session_id":"thr-1","turn_id":"turn-42","agent_id":"agent-7","agent_type":"worker","transcript_path":null,"cwd":"/w","hook_event_name":"PostToolUse","model":"example","permission_mode":"default","tool_name":"mcp__fs__read","tool_use_id":"call-17","tool_input":{"path":"/w/.agents/skills/docx-ooxml/SKILL.md"},"tool_response":{"content":[{"type":"text","text":"Preview only"}]}}
```

**Codex compaction and fork.** Use successful root `PostCompact` as the invalidation boundary for this fixture contract. The bridge binds an immutable compaction occurrence ID to the turn, generation and trigger. Multiple compactions within one turn need distinct occurrence IDs. The following valid claims map to `ContextInvalidated(expected_gen)`. `PreCompact` is intent and `SessionStart(source="compact")` is the later notification. Both return `{}` with no second invalidation. For a verified lifecycle with `SessionStart(source="startup")`, use `Start`. For a verified `clear` of the same identity, invalidate once. Resume preserves state only when continuity is verified. If a trusted lifecycle reports changed history, invalidate once. A verified `SessionStart(source="fork")` maps to `Fork` only with both parent provenance and a fresh child identity from the bridge. The parent stays unchanged, and the child starts at generation `1` with empty bindings. Without identity or correlation, use a no-op.

```json
{"session_id":"thr-1","turn_id":"turn-42","transcript_path":null,"cwd":"/w","hook_event_name":"PostCompact","model":"example","trigger":"auto"}
```

**Antigravity prompt and push.** Verify `conversationId` and the worktree from `workspacePaths`/the launch. `PreInvocation` carries `lastUserInput`. Derive the typed event identity from the verified conversation, generation and invocation reference. Use `invocationNum` only when the bridge proves uniqueness within the generation. Use a host turn key only when a verified user turn identity is supplied. Otherwise use the synthetic sequence for the authenticated prompt event. Repeated model invocations for one verified user turn reuse its verdict and emit at most once. Without an identifiable user prompt occurrence, emit `{}`. The first object below is input for conversation `c1`, invocation `5`, and the second is the push response at exit `0`. A trusted `SessionStart` can create a fresh conversation. Do not infer compaction or fork from a repeated `PreInvocation`.

```json
{"conversationId":"c1","workspacePaths":["/w"],"hookEventName":"PreInvocation","invocationNum":5,"lastUserInput":"Format the table"}
```

```json
{"injectSteps":[{"systemMessage":{"systemMessage":"Load with load_skill(\"docx-ooxml\").\n"}}],"terminationBehavior":""}
```

**Antigravity tool evidence.** Use `toolCall.id` as the tool invocation identity if present, scoped by verified conversation, generation and event kind. `stepIdx` is only a fallback discriminator if the bridge proves its stability and uniqueness. A child conversation uses its own verified identity. `rootConversationId` alone identifies the root, not a complete ancestry proof. The `result` and `error` fields are observed hook evidence. A headless `step_update` can expose `conversation_id`, `step_index`, `state`, `tool_name` and `tool_info.output`. `DONE` or a top-level `result.status` alone does not prove full content in model context. The following edit fixture yields observation only, with response `{}`. Use the authenticated host receipt rule for any delivery transition. [Antigravity headless output](https://antigravity.google/docs/cli/headless/).

```json
{"conversationId":"c1","rootConversationId":"c1","workspacePaths":["/w"],"hookEventName":"PostToolUse","stepIdx":3,"toolCall":{"id":"call_1","name":"edit_file","args":{"Path":"/w/src/lib.rs"}},"error":"","result":"Made 1 replacement in /w/src/lib.rs."}
```

The Antigravity command-hook shape is drawn from Hookah commit `8df8550dc752a4736b6970345f665b5612a4760f` (`crates/harness/src/hooks/antigravity/payload.rs` and `crates/cli/tests/e2e.rs`). Use the [FSM](../specs/core/session-state-machine.md) for binding, generation, fork, and invalidation. Unverified payloads and tool completion with missing provenance or completeness never change live delivery state.

## Fail-Open and Degradation Model

The [interface contract](../specs/interfaces/mcp-and-cli.md#mandatory-startup-configuration-gate) defines startup, doctor probe precedence, and output for auth, transient, offline and privacy outcomes. An auth-origin breaker denial preserves `SCORER_AUTH_FAILED`. Online hooks omit recommendation output on failures and on offline mode.

Hook storage failures or malformed input produce the host no-op and a diagnostic. CLI and MCP return the corresponding typed error through their configured stream. Corrupt disposable cache entries are misses. The validator excludes malformed skills and exposes the issue through `skills validate` and doctor. Setup and uninstall use the [guarded replacement contract](../specs/core/activation-and-formal-invariants.md#guarded-replacement).

## Concurrency Model

Because short-lived hook processes, a long-lived `stdio MCP` process, parallel subagents, and an optional `skill-issue ui` server can execute simultaneously on the same workstation:

1. **SQLite WAL mode is mandatory** with `busy_timeout = 2000ms` (`500ms` default on foreground hooks) and `synchronous = FULL`.
2. **Idempotent single-transaction writes.** Every hook receipt (`processed_events`), FSM transition (`session_skill_states`), and UI change-feed entry (`state_events`) commits atomically inside one `BEGIN IMMEDIATE` transaction and commits before output. Retries cannot re-emit a committed recommendation. A crash after commit may omit stdout without losing the durable SSE delta.
3. **Cross-process circuit breaker with atomic half-open probe leasing.** Breaker state lives in SQLite (`circuit_breaker`) with `probe_owner`, `probe_lease_until_ms`, and `probe_epoch` so only one process executes a recovery probe after cooldown expiry and stale probe completions are rejected.
4. **Filesystem writes.** Cache artifacts use atomic replacement. Managed source and config changes use guarded replacement, durable backups and pre/post-image verification.
5. **Lock-free pure core.** Zero global mutable singletons, zero I/O, and zero `async fn` exist in `skill-issue-domain`.

## Cross-Platform Strategy

- **Primary target:** macOS (`aarch64-apple-darwin`, `x86_64-apple-darwin`).
- **Secondary targets designed from day one:** Linux (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`) and Windows (`x86_64-pc-windows-msvc`).
- **Path display:** Normalize display separators to `/` after verified handle resolution.
- **Portable file identity:** Use Unix `(dev, ino)` or Windows `(volume_serial, file_index)`, with the [anchored walk](../specs/core/activation-and-formal-invariants.md#4-path--symlink-containment-thm-path-) supplying the scope proof.
- **Directory roots:** Global canonical skill library is always `~/.agents` (Linux/macOS) / `%USERPROFILE%\.agents` (Windows). Durable state & backups live in `~/.local/share/skill-issue` (`XDG_DATA_HOME` / `%LOCALAPPDATA%\skill-issue`). Disposable cache lives in `~/.cache/skill-issue` (`XDG_CACHE_HOME` / `%LOCALAPPDATA%\skill-issue\cache`, including the single disposable scorer cache `scorer/scores.sqlite3`). User config (including tightening-only `[projects."<canonical_repo_path>"]` overrides) lives centrally at `~/.config/skill-issue/config.toml` (`$XDG_CONFIG_HOME/skill-issue/config.toml` on Unix/macOS; `%APPDATA%\skill-issue\config.toml`, fallback `%LOCALAPPDATA%\skill-issue\config.toml`, on Windows). `skill-issue` never creates or reads config files inside user project repositories.

## Boundary Between `v0.1.0` and `v0.2.0`

| Capability | `v0.1.0` Scope | `v0.2.0` Boundary |
|---|---|---|
| Single canonical global library (`~/.agents`) + additive scoped project roots | Included | — |
| Push hooks (Codex CLI, Antigravity CLI, extensible adapters) | Included | Additional harness adapters as verified |
| Pull interfaces (`stdio MCP` + JSON/JSONL CLI) | Included | — |
| Single `/v1/systemone` scorer + SQLite FTS5 hybrid pre-filter | Included | Optional local inference server still behind `/v1/systemone` |
| Local observability & control UI (`skill-issue ui` + Orca/T3/VS Code protocol) | Included | Richer analytics / team dashboard sync |
| Package installation from npm/GitHub URLs, marketplace, remote updates | Excluded | Planned `v0.2.0` |
| Automated rewriting/editing of `SKILL.md` methodology prose | Excluded | Excluded |
| Executing scripts bundled inside skills | Excluded (always host harness responsibility) | Excluded |

## Related Documents

- Baseline scoring contract (`E1` anchor): [`baseline-scoring.md`](baseline-scoring.md)
- SQLite & cache architecture: [`storage-and-cache.md`](storage-and-cache.md)
- System One wire contract: [`systemone-protocol.md`](systemone-protocol.md)
- Spec index: [`../specs/index.md`](../specs/index.md)
