# Specifications Index

Specifications for `skill-issue` `v0.1.0` and explicit boundaries for `v0.2.0`. Directory layout obeys the Rule of Four (at most 4 files and 8 subdirectories per directory).

## Core Specifications (`core/`)

| Document | Scope | Formal Verification IDs |
|---|---|---|
| [`core/retrieval-and-coherence.md`](core/retrieval-and-coherence.md) | Scoped body-aware FTS5/BM25 retrieval at all catalog sizes, RU/EN tokenization, shortlist cap (`64`/`128`), `InvocationGovernor` & `StableAck`, `TouchSet` deferred domain signals, deterministic topic drift & EMA hysteresis, post-hysteresis abstention, baseline push + tool-search replay oracles, promotion gates. | Cross-refs `THM-RANK-*`, `THM-ACT-*`, `THM-GOV-*`, `THM-RG-03` |
| [`core/session-state-machine.md`](core/session-state-machine.md) | Harness-namespaced session delivery FSM, strict verified-delivery rule, `ReadGuard` classifier and verified vs unverified native reads, total transition table incl. `Fork`, replay horizon & durable watermark, idempotency, subagent isolation. | `THM-SM-01` .. `THM-SM-12`, `THM-RG-01` .. `THM-RG-02` |
| [`core/activation-and-formal-invariants.md`](core/activation-and-formal-invariants.md) | Integer basis-point activation/hysteresis/budgets, symmetric conflicts, deterministic tie-breaking (no signed-zero anomaly), atomic-lease circuit breaker, TOCTOU-safe discovery vs resource containment, atomic provenance-aware config patching/rollback, `ReadGuard`/`TouchSet`/`InvocationGovernor` formal theorems. | `THM-ACT-01`..`06`, `THM-RANK-01`..`04`, `THM-CB-01`..`03`, `THM-PATH-01`..`04`, `THM-PATCH-01`..`05`, `THM-RG-01`..`03`, `THM-GOV-01`..`02` |
| [`core/skill-library-governance.md`](core/skill-library-governance.md) | Sole global `~/.agents` library, additive scoped roots & shadowing, divergent-root detection/remediation, frontmatter-only pre-image-verified repair with durable backups, `v0.2.0` package boundary. | Cross-refs `THM-PATH-*` |

## Interface Specifications (`interfaces/`)

| Document | Scope |
|---|---|
| [`interfaces/mcp-and-cli.md`](interfaces/mcp-and-cli.md) | Mandatory startup scorer config gate, stream framing isolation, harness-namespaced session binding, stdio MCP tools (`search_skills`, `load_skill` with `version`/`provenance`/chunked full-read, `read_skill_resource`, `skill_status`, compatibility aliases), canonical CLI surface, exit codes. |
| [`interfaces/companion-ui-protocol.md`](interfaces/companion-ui-protocol.md) | Authenticated loopback HTTP JSON + SSE protocol (`skill-issue ui`), read-only previews (no `ui` FSM channel), atomic `state_events` cursor + resync, idempotency/`expected_generation` guards. |

## Architecture References

- [`../arch/overview.md`](../arch/overview.md) — Crate topology, DAG, sync pure domain, harness hook contracts, startup/fail-open model, concurrency.
- [`../arch/baseline-scoring.md`](../arch/baseline-scoring.md) — Clean-room `/v1/systemone` baseline scoring contract (`E1` anchor).
- [`../arch/storage-and-cache.md`](../arch/storage-and-cache.md) — Centralized user `config.toml` precedence, scoped SQLite WAL + stored-content FTS5 schema, durable governor accounting, disposable `scores.sqlite3` & `mutants/` cache, durable backups, outbound privacy policy.
- [`../arch/systemone-protocol.md`](../arch/systemone-protocol.md) — Single `/v1/systemone` wire protocol, mandatory startup env contract, outbound privacy gate, typed `__none__` sentinel, multi-chunk precedence, atomic half-open probe leasing.
