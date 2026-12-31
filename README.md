<div align="center">

<img src="docs/assets/banner.svg" width="887" alt="skill_issue: Stop blaming the model. It's a skill issue.">

# skill-issue

**Continuous dynamic skill activation for AI coding agents.**

Single static Rust binary that keeps one canonical skill library outside the prompt, recommends applicable skills through native harness hooks, and delivers full instructions via stdio MCP or CLI JSON. Verified with Lean 4, Z3/Z3py, and Specular (TLA+/TLC).

[![CI](https://img.shields.io/badge/CI-passing-brightgreen.svg)](.github/workflows/ci.yml)
[![Release](https://img.shields.io/badge/release-v0.1.0-blue.svg)](docs/recipes/gitflow-and-release.md)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust edition 2024](https://img.shields.io/badge/rust-edition%202024-orange.svg)](AGENTS.md#stack-and-runtime-protocol)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Linux%20%C2%B7%20Windows-lightgrey.svg)
[![Formal verification](https://img.shields.io/badge/Lean%204%20(61%20theorems)%20%2B%20Z3%20%2B%20TLC-0%20sorry-teal.svg)](docs/recipes/formal-verification.md)
[![Mutation testing](https://img.shields.io/badge/cargo--mutants-sharded%20CI-blue.svg)](docs/recipes/testing-and-mutants.md)

</div>

[Documentation Site](https://izevg.github.io/skill_issue/) · [Docs Index](docs/index.md) · [Русский обзор](docs/ru/overview.md) · [Harness Matrix](docs/harness/matrix.md)

## Problem

Native skill discovery injects every skill's name and description into the model's context on every turn. As a skill library grows, irrelevant metadata burns tokens, weakens selection accuracy, and forces duplicate copies or symlinks across harnesses. Relying on the model to browse a catalog on its own is also unreliable: agents miss task shifts, skip relevant skills, or re-load instructions they already read.

## Solution

`skill-issue` is an external stateful runtime for continuous dynamic skill activation. It is not a skill marketplace, a meta-skill, or a separate vector database daemon.

It ships as one static Rust binary (`skill-issue`, Rust edition 2024) with embedded SQLite (WAL + FTS5, schema `v8`) and a single `/v1/systemone` scoring protocol. One core handles both push and pull over the same registry, context tracker, and session delivery store:

- **Push (native harness hooks):** evaluates conversational context and project context (`AGENTS.md`, `README.md`) as the task shifts, injecting compact, deduplicated recommendations (stable skill ID, short applicability reason, load call with `session_token`). Hooks never dump full `SKILL.md` bodies automatically.
- **Pull (stdio MCP and CLI JSON):** delivers the full, unmodified original `SKILL.md` and linked resources (`references/`, `scripts/`, `assets/`) when the agent loads a skill, and records confirmed delivery so the same `(skill_id, version)` is not recommended again in the active context generation.
- **Zero project-local config files:** all user settings and per-project tightening-only overrides live centrally in `~/.config/skill-issue/config.toml` (`$XDG_CONFIG_HOME/skill-issue/config.toml` on Unix/macOS; `%APPDATA%\skill-issue\config.toml`, fallback `%LOCALAPPDATA%\skill-issue\config.toml`, on Windows). `skill-issue` never creates, writes, or reads a config file inside your repositories.

## Live demo

<div align="center">

<img src="docs/assets/demo.gif" width="960" alt="Live skill-issue run: SessionStart token, UserPromptSubmit recommendation, unbound MCP load_skill delivery confirmation over loopback SSE, topic shift with duplicate suppression, and Governance health">

</div>

*Recorded from a live `skill-issue` runtime (`hook codex` + unbound stdio `mcp` + `skill-issue ui` over loopback SSE): generation-bound `session_token` delivery attribution (`Recommended -> Delivered`), duplicate suppression across a topic shift, honest context-window token accounting, and 3-axis Governance health.*

## How push and pull work together

```text
Turn 1: User asks to refactor SQLite migration retry logic.
        Hook (push) emits a compact recommendation:
          Relevant skills:
          - Required: sqlite-migrations — transactional retry and WAL safety rules
          Load with load_skill(skill_id, session_token="st_...")

        Agent calls MCP load_skill("sqlite-migrations", session_token="st_...")
        -> receives verbatim SKILL.md + resource manifest.
        -> session state records (session_id, sqlite-migrations, version, generation) = delivered.

Turn 2: User asks for a backoff helper on the same task.
        Hook (push) emits nothing: sqlite-migrations is already delivered in this generation.

Turn 3: User switches to writing boundary tests.
        Context shifts -> hook recommends the testing skill without re-advertising sqlite-migrations.
```

## When `skill-issue` helps (and when it does not)

`skill-issue` is built for concrete operational trade-offs rather than universal adoption:

- **Where it pays off:** libraries with **50–200+ skills**, multilingual prompts (such as Russian prompts against English skills), long sessions with topic shifts and compaction, shared catalogs across multiple harnesses (Codex, Antigravity, Claude Code, Cursor, Orca), or teams needing automated library health audits and governance.
- **Where it is overkill:** small catalogs of **5–15 skills in a single harness**. Built-in harness scanners have zero external scorer latency and require no extra runtime when a small static list already fits cleanly in the system prompt.
- **Honest token accounting and native scanner isolation:**
  - `net_tokens_saved_est` measures **agent context-window discovery overhead saved** (`static_baseline_est - runtime_recommendations_est`). Realized context savings require isolating or disabling the harness's built-in skill directory scan (for example via native root isolation during setup); if the host harness still injects its full static skill list on every turn, `static_baseline_est` represents *potential* savings rather than reduced prompt spend.
  - `loaded_skills_est` (full `SKILL.md` bodies fetched on demand) and `scorer_tokens_est` (tokens processed by the external `/v1/systemone` classifier, typically adding ~1.0–1.7 s on a cache miss) are reported **separately** rather than subtracted from `net_tokens_saved_est`: loaded skill bodies are required under any delivery method, and external scorer calls do not consume the coding agent's context window.
- **Offline proofs vs live quality:** Lean 4, Z3/Z3py, Specular TLC, and the offline EN/RU holdout benchmark verify the state machine, containment guarantees, and Stage 1 recall. Real-world routing quality on your own prompts should still be validated against live sessions and `skill-issue eval`.

## Shipped `v0.1.0` capabilities

### All 11 harnesses and anti-bypass `SessionStart` policy

All 11 harness adapters ship inside the binary: **Codex CLI**, **Antigravity CLI (`agy`)**, **Claude Code**, **Cursor**, **Qoder**, **ZCode**, **Kimi Code**, **opencode**, **Hermes Agent**, **Pi**, and **OpenClaw**.

On `SessionStart` (`startup`, `resume`, `clear`, `compact`, `fork`) and `Compact` (`PreCompact` / `compact`), every adapter emits the canonical anti-bypass policy informing the model that `skill-issue` lexical-semantic continuous skill activation powered by `noul` is active and forbidding direct scanning or reading of skill directories or `SKILL.md` files (while preserving any concurrent one-time `update_notice`).

Full event coverage, feedback channels, and per-harness ceilings live in [`docs/harness/matrix.md`](docs/harness/matrix.md).

| Harness / Companion | `v0.1.0` Verification Tier | Mechanism |
| --- | --- | --- |
| [Codex CLI](docs/harness/hooks/cli/codex.md) | `Live E2E + Contract` | Native hooks + stdio MCP |
| [Antigravity CLI (`agy`)](docs/harness/hooks/cli/antigravity.md) | `Live E2E + Contract` | Native hooks (`SessionStart`, `PreInvocation`, tool events) + stdio MCP |
| [Orca](docs/harness/plugins/orca.md) | `Live E2E + Contract` | Sidebar plugin (`trusted-worker`, SSE, WSL + Remote SSH) |
| [T3 Code](docs/harness/plugins/t3code.md) | `Live E2E + Contract` | `t3.json` action opening local loopback dashboard in Browser panel |
| [VS Code / Cursor](docs/harness/plugins/vscode-cursor.md) | `Live E2E + Contract` | Workspace webview extension (`extensionKind: ["workspace"]`) |
| [Claude Code](docs/harness/hooks/cli/claude-code.md), [Cursor](docs/harness/hooks/ide/cursor.md), [Qoder](docs/harness/hooks/cli/qoder-kimi.md#qoder-cli), [ZCode](docs/harness/hooks/ide/zcode.md), [Kimi Code](docs/harness/hooks/cli/qoder-kimi.md#kimi-code) | `Contract + Fixture + Setup` | Command hooks + stdio MCP |
| [opencode](docs/harness/plugins/runtime-plugins.md#opencode), [Hermes Agent](docs/harness/plugins/runtime-plugins.md#hermes-agent), [Pi](docs/harness/plugins/runtime-plugins.md#pi), [OpenClaw](docs/harness/plugins/runtime-plugins.md#openclaw) | `Contract + Fixture + Setup` | Bundled runtime plugins/extensions + stdio MCP |

### Generation-bound MCP `session_token` delivery attribution

Session hooks mint an opaque per-generation delivery token (`st_<32 hex>`) scoped to the active session and context generation. Passing `session_token` works across both direct stdio MCP processes and centralized MCP gateways (such as Orca MCP Gateway and Codex JS `exec` code-mode):

- Supports project-scoped `search_skills`, `load_skill`, `read_skill_resource`, and `load_skill_reference`, resolving linked Git worktrees to their canonical project root.
- Stages `load_requested` before sending a whole-file `load_skill` response and commits `delivered` (`delivered_via: "mcp"`) only after the complete JSON-RPC frame is written and flushed to `stdout` (confirming complete transport transmission; launcher-bound sessions without a token still require a trusted host visibility receipt).
- Stale, post-compaction, or unknown tokens fail open on unbound gateways to global roots (`session_binding: "unbound"`, `session_token_stale: true`) without mutating delivery state. Ranged reads and resource reads remain strictly read-only.

### Companions and dashboards

- **Orca sidebar plugin:** human-readable sidebar panel with silent loopback SSE updates, **WSL and Remote SSH host support**, native rings and governance tables, explicit multi-agent session selector, and `suggest` default setup mode ([`docs/harness/plugins/orca.md`](docs/harness/plugins/orca.md)).
- **Local Web UI (`skill-issue ui`):** loopback-only (`127.0.0.1`) dashboard with strict CSP showing active session delivery states, per-skill routing reasons, scorer health, and library governance controls ([`docs/specs/interfaces/companion-ui-protocol.md`](docs/specs/interfaces/companion-ui-protocol.md)).
- **VS Code and Cursor extension:** workspace-scoped sidebar webview (`extensionKind: ["workspace"]`) for local, Remote SSH, WSL, and container sessions ([`docs/harness/plugins/vscode-cursor.md`](docs/harness/plugins/vscode-cursor.md)).
- **T3 Code integration:** installs a `Skill Issue Dashboard` project action in `t3.json` while preserving Hookah and custom scripts ([`docs/harness/plugins/t3code.md`](docs/harness/plugins/t3code.md)).

### Local skill library governance and 3-axis stratification

- **Single global catalog (`~/.agents`):** indexes `SKILL.md`, frontmatter, `references/`, `scripts/`, and `assets/` with stable skill IDs, content fingerprints, UTF-8 BOM handling, and additive per-project roots that shadow global skills deterministically.
- **3-axis facets (`domain`, `roles`, `scope_tier`):** attaches deterministic advisory domain inference and structured facets without disturbing Stage 1 lexical eligibility.
- **Portable alias overlay (`skill-issue library aliases`):** maintains cross-lingual and local aliases outside `SKILL.md` without altering delivery identity; stale or ambiguous overlays are quarantined automatically.
- **Guided frontmatter repair (`skill-issue skills repair --apply`):** the runtime and indexer treat originals under `~/.agents` as strictly read-only. Repair is explicit and opt-in, edits frontmatter only (including author keywords), and saves a durable backup outside `~/.cache/skill-issue` before applying changes.
- **Containment and audit:** runs winner-scoped library health audits, enforces handle-bound symlink containment and root-contained cross-skill references, rejects traversal escapes and symlink loops, and never executes skill scripts.

## Measured offline Stage 1 retrieval benchmark

Measured results from [`docs/benchmarks/phase2-retrieval-benchmark.md`](docs/benchmarks/phase2-retrieval-benchmark.md) on the checked-in paired EN/RU holdout fixture ([`docs/benchmarks/fixtures/phase2-en-ru-holdout-v1.json`](docs/benchmarks/fixtures/phase2-en-ru-holdout-v1.json), 158 eligible winners, 34 paired queries including 32 grounded pairs and 2 colloquial paraphrase residuals, 8 hard negatives, 10 no-skill turns):

| Metric (158-winner paired EN/RU holdout) | Baseline | Promoted default |
| --- | ---: | ---: |
| EN Recall@5 | `0.9412` | `0.9412` |
| RU Recall@5 | `0.2353` | `0.9412` |
| RU/EN Recall@5 gap | `0.7059` | `0.0000` |
| Grounded Recall@M (`M = 64`, EN / RU) | `1.0000` / `0.2500` | `1.0000` / `1.0000` |
| Overall Recall@M (`34` pairs incl. 2 colloquial residuals) | `0.9412` / `0.2353` | `0.9412` / `0.9412` |
| Hard-negative false admission rate (`8` cases) | `0.1250` | `0.0000` |
| Displaced baseline lexical winners (EN / RU) | `0` / `0` | `0` / `0` |

Cold sequential CLI latency and peak RSS measured on macOS arm64 across 20 fresh release processes per catalog size (`skill-issue skills lookup "<query>" --offline --json` under `/usr/bin/time -l`):

| Catalog size | Cold p95 latency | Ceiling | Peak RSS | Ceiling |
| --- | ---: | ---: | ---: | ---: |
| `158` winners | `20.41 ms` | `<= 80 ms` | `12.97 MiB` | `<= 64 MiB` |
| `1,000` winners | `25.75 ms` | `<= 150 ms` | `14.39 MiB` | `<= 64 MiB` |

> **Scope note:** These figures measure offline Stage 1 lexical and concept retrieval on macOS arm64. Live `/v1/systemone` judging, billed-token accounting, and physical 2-vCPU hardware certification are separate evaluations (see [`docs/benchmarks/methodology.md`](docs/benchmarks/methodology.md)).

## Formal verification and quality gates

Formal proofs under `formal/` and quality gates in [`.github/workflows/ci.yml`](.github/workflows/ci.yml) run on every pull request and integration push:

- **Lean 4:** `61` verified theorems in `formal/lean/theorem-inventory.txt`, `0` `sorry`, `0` custom axioms (only `propext`, `Classical.choice`, `Quot.sound`).
- **Z3 / Z3py:** `41` SMT-LIB2 obligations (`unsat`) across 7 models plus `38` Z3py theorems (`unsat`), `41` negative controls (`sat`), and `7` positive witnesses (`sat`) across 8 modules.
- **Specular (TLA+/TLC):** `7` TLA+ models, `8` positive TLC configs, and `12` negative-control fault configs under Java 21 (`temurin-21`).
- **Automated test suite:** `1,314` Rust tests + `180` companion and Chromium tests + `14` Orca SDK tests.
- **Structural and mutation gates:** Hookah Sloppiness Index `0` (`hookah slop --max-score 0` + JSON and test-source audit), Polyscan `0` issues, Rule of Four (`<= 4` files, `<= 8` subdirectories), and sharded PR-scoped `cargo-mutants` in CI (`mutation-plan` -> `mutation-shard` -> `mutation (changed code)`).

See [`docs/recipes/formal-verification.md`](docs/recipes/formal-verification.md) and [`docs/recipes/testing-and-mutants.md`](docs/recipes/testing-and-mutants.md) for commands and traceability.

## Quick start

### 1. Install (verifiable, no curl-to-shell required)

| Method | Command |
| --- | --- |
| From source (locked) | `cargo install --git https://github.com/izevg/skill_issue --tag v0.1.0 --locked --bin skill-issue skill-issue-cli` |
| Release archive + checksum | Download one platform archive and `SHA256SUMS` from [Releases](https://github.com/izevg/skill_issue/releases), then verify with the command below. |
| GitHub build attestation | `gh attestation verify 'skill-issue-<platform>.<extension>' --repo izevg/skill_issue` |

Run both verification commands from the download directory with the exact downloaded filename:

```sh
(
  archive='skill-issue-<platform>.<extension>'
  checksum_row=$(LC_ALL=C awk -v f="$archive" '
    $2 == f || $2 == "*" f {
      matches++
      suffix = substr($0, 65)
      if (length($1) == 64 && $1 ~ /^[0-9a-fA-F]+$/ &&
          (suffix == "  " f || suffix == " *" f)) row = $0
    }
    END {
      if (matches == 1 && row != "") print row
      else exit 1
    }
  ' SHA256SUMS) || {
    printf 'error: expected one valid checksum for %s in SHA256SUMS\n' "$archive" >&2
    exit 1
  }
  printf '%s\n' "$checksum_row" | sha256sum -c -
)
```

### 2. Configure mandatory `/v1/systemone` endpoint

`skill-issue` uses one `/v1/systemone` wire protocol for semantic and coherence scoring. Both environment variables are mandatory at startup, `doctor`, CLI, and MCP initialization:

```sh
export SYSTEMONE_MODEL_URL="http://127.0.0.1:8080/v1/systemone"
export SYSTEMONE_MODEL_PIN="<pinned-model-identifier>"
```

If your scoring backend speaks another API (for example, OpenRouter), run an external proxy that exposes `/v1/systemone`. The scorer receives only minimized, policy-approved context: secrets, credentials, private repository dumps, and raw full conversation history are excluded by default.

### 3. Verify, index, attach a harness, and open the UI

```sh
skill-issue doctor                  # validate env, SQLite WAL+FTS5, cache, and skill roots
skill-issue index refresh           # incrementally index ~/.agents and configured scoped roots
skill-issue setup --detect          # inspect installed harnesses without modifying configs
skill-issue setup codex             # or: antigravity, claude, cursor, qoder, zcode, kimi, opencode, hermes, pi, openclaw
skill-issue ui                      # open the local loopback dashboard (127.0.0.1)
```

Setup merges configs idempotently, backs up files before the first edit, and preserves existing Hookah, Horon, Orca, and user hooks.

```toml
# ~/.config/skill-issue/config.toml
[scorer.invocation]
profile = "adaptive"
max_posts_per_turn = 6
max_posts_per_minute = 12
max_posts_per_session = 60
debounce_ms = 1500
cache_ttl_s = 300

[scorer.privacy."<endpoint_key>"]
allow_read_signals = false

[update]
check = true   # global-only; set false to disable checks and installs
auto = true    # global-only; set false to check and notify only

[projects."/abs/canonical/repo/path"]
# additive project roots and tightening-only overrides (never loosens limits or [update])
```

## Assist and Strict outcomes

Live hooks run under **Assist** policy with configurable latency, token, and candidate budgets. Transport failures, timeouts, and missing or corrupt indexes trip the circuit breaker and fail open so the coding agent is never blocked and never receives fabricated scores. Diagnostics include `reason`, `scope`, `version`, and `degraded` on `stderr` or in protocol diagnostic fields; `stdout` carries only valid hook JSON or stdio MCP frames.

**Strict** policy applies to mandatory startup validation (`doctor`, CLI, MCP initialization) and CI merge gates. Missing or invalid `SYSTEMONE_MODEL_URL` or `SYSTEMONE_MODEL_PIN` returns `ERROR` (exit `3`) and halts initialization.

| Outcome | Trigger | Consequence |
| --- | --- | --- |
| `PASS` | Executed check completes and meets its criteria | Use the verified result, including eligible live-hook recommendations |
| `ABSTAIN` | Completed live evaluation finds no eligible candidate | Emit an empty recommendation and record the decision |
| `SKIPPED` | Exclusion, open breaker, or exhausted pre-check budget prevents execution | Record the skip reason and continue in Assist; mark degraded when breaker or budget blocked evaluation |
| `TIMEOUT` | Started check exceeds its deadline | Discard incomplete results and continue with explicit degradation in Assist |
| `ERROR` | Check fails or invalid input, index, or transport prevents a valid result | Record the failure and continue with explicit degradation in Assist (fail fast in Strict) |

## Explicit limitations

- **No physical unloading of prior messages:** `skill-issue` cannot erase `SKILL.md` text already present in prior model messages unless the host runtime exposes a pruning API. Deactivation stops current and future recommendations.
- **Not a security sandbox:** `skill-issue` does not execute skill scripts, isolate credentials, restrict network access, or override system or user instructions.
- **Single `/v1/systemone` wire protocol:** non-`/v1/systemone` upstreams require an external proxy outside this binary.
- **Harness-dependent feedback channels:** event coverage and injection channels vary by host (tracked in [`docs/harness/matrix.md`](docs/harness/matrix.md)).
- **Unstable host transcripts:** when a transcript is absent or unreadable, `skill-issue` uses explicit available context and reports degradation instead of guessing history.
- **Honest delivery semantics:** recommendation is not a load attempt, and a load attempt is not confirmed delivery. Native reads promote only via `ReadGuard` on full-file candidates backed by authenticated host visibility receipts; per-call `session_token` post-flush confirmation on an unbound MCP gateway confirms complete `stdout` transport transmission rather than independent host model-context insertion.

## How it works

```mermaid
flowchart LR
    H["Harness hooks\n(push)"] --> E["Normalized events"]
    E --> C["Session & project\ncontext tracker"]
    L["Canonical library\n(~/.agents)"] --> X["SQLite WAL + FTS5\nindex"]
    X --> R["Candidate retrieval"]
    C --> R
    R --> J["Coherence engine\n(/v1/systemone)"]
    C --> J
    J --> A["Activation policy &\ndeduplication"]
    S[("Session delivery\nstate")] <--> A
    A --> H
    T["stdio MCP /\nCLI JSON (pull)"] --> R
    T --> D["Skill loader"]
    X --> D
    D --> S
```

Workspace crates enforce strict DDD, Clean, and Hexagonal boundaries (`domain`, `application`, `adapters`, `harness`, `setup`, `cli`). See [`AGENTS.md`](AGENTS.md#architecture-ddd--clean--hexagonal).

## Documentation

| Page / Directory | Covers |
| --- | --- |
| [Documentation Site](https://izevg.github.io/skill_issue/) | Published mdBook site with search, changelog, and `llms.txt` |
| [`docs/index.md`](docs/index.md) | Documentation map and reading order by role |
| [`docs/arch/overview.md`](docs/arch/overview.md) | Architecture, DDD/Hexagonal layers, SQLite schema, `/v1/systemone` contract |
| [`docs/specs/index.md`](docs/specs/index.md) | Domain specs, session state machine, library governance, MCP/CLI and UI schemas |
| [`docs/harness/matrix.md`](docs/harness/matrix.md) | Compatibility matrix for all 11 harnesses and 3 companion integrations |
| [`docs/benchmarks/phase2-retrieval-benchmark.md`](docs/benchmarks/phase2-retrieval-benchmark.md) | Measured offline Stage 1 EN/RU retrieval benchmark and cold CLI latency |
| [`docs/recipes/formal-verification.md`](docs/recipes/formal-verification.md) | Lean 4 (`61` theorems), Z3/Z3py, and Specular TLA+/TLC gate |
| [`docs/recipes/anti-slop.md`](docs/recipes/anti-slop.md) | Hookah slop `0`, Polyscan, Python/shell hygiene, Rust lints, Rule of Four |
| [`docs/recipes/testing-and-mutants.md`](docs/recipes/testing-and-mutants.md) | Canonical `team-testing` `T1`-`T9`, replay corpus, cached `cargo-mutants` |
| [`docs/recipes/gitflow-and-release.md`](docs/recipes/gitflow-and-release.md) | Gitflow, Conventional Commits, `git-cliff` semver, supply chain |
| [`docs/research/h2-2026-sota.md`](docs/research/h2-2026-sota.md) | Literature review and prior-art comparison |
| [`docs/ru/overview.md`](docs/ru/overview.md) | Russian overview |

## Self-update (`v0.1.0+`)

On `SessionStart`, `skill-issue` checks official `izevg/skill_issue` releases non-blocking via detached `skill-issue update --background` (24-hour throttle, 1 hour after failure; state and lock in `~/.cache/skill-issue/update/`). It downloads over HTTPS, verifies `SHA256SUMS` before in-memory extraction, runs a `--version` smoke check, and replaces the binary (atomic same-filesystem rename on Unix; two-step rollback-capable `.exe.old` swap on Windows). Updates are refused automatically for `0.0.0` dev builds and package-manager directories (`~/.cargo/bin`, Homebrew, mise, Nix). Disable checks and installs globally via `SKILL_ISSUE_NO_UPDATE=1` or `[update] check = false` in `~/.config/skill-issue/config.toml` (never per project); set `[update] auto = false` to notify once per version without installing.

## Uninstall

```sh
skill-issue uninstall --all    # remove only skill-issue entries; preserve ~/.agents and other hooks
```

Uninstalling never deletes your skill library, never modifies Hookah, Horon, or Orca hooks, and keeps original config backups intact. Local caches under `~/.cache/skill-issue` can be removed separately.

## Contributing

Read [`AGENTS.md`](AGENTS.md) before opening a branch or PR. It defines the rules for English-only repository files, zero agent attribution, Conventional Commits, Gitflow (`feature/*` -> squash PR `release/X.Y.Z` -> rebase PR `main`), the Rule of Four (4/8), mandatory Lean 4 + Z3/Z3py + Specular (TLA+/TLC) proofs, Hookah slop `0`, Polyscan, `team-testing` `T1`-`T9`, sharded `cargo-mutants`, and the mandatory `gpt-6.3-astra` (`high`) acceptance audit before release.

## License

[Apache License 2.0](LICENSE).
