<div align="center">

<img src="docs/assets/banner.svg" width="887" alt="skill_issue: Stop blaming the model. It's a skill issue.">

# skill-issue

**Continuous dynamic skill activation for AI coding agents.**

Stateful single-binary Rust runtime that keeps one canonical skill library outside the prompt, recommends applicable skills through native harness hooks, and delivers full instructions via stdio MCP or CLI JSON — backed by Lean 4, Z3/Z3py, and Specular (TLA+/TLC) invariants.

[![CI](https://img.shields.io/badge/CI-configured-blue.svg)](.github/workflows/ci.yml)
[![Release](https://img.shields.io/badge/release-pre--v0.1.0-orange.svg)](docs/recipes/gitflow-and-release.md)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust edition 2024](https://img.shields.io/badge/rust-edition%202024-orange.svg)](AGENTS.md#stack-and-runtime-protocol)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Linux%20%C2%B7%20Windows-lightgrey.svg)
[![Formal verification](https://img.shields.io/badge/Lean%204%20%2B%20Z3py%20%2B%20TLC-0%20sorry%20gate-teal.svg)](docs/recipes/formal-verification.md)
[![Mutation testing](https://img.shields.io/badge/cargo--mutants-incremental%20gate-blue.svg)](docs/recipes/testing-and-mutants.md)

</div>

[Documentation](docs/index.md) · [Russian overview](docs/ru/overview.md) · [Harness Matrix](docs/harness/matrix.md)

> **Status:** `skill-issue` is under active pre-`v0.1.0` engineering. Governance, recipes,
> architecture specs, research, benchmark protocol, the day-0 quality harness, and the formal
> verification suites (`formal/lean/`, `formal/z3/`, `formal/specular/`) are merged and passing on
> `release/0.1.0`; the Rust workspace follows in Wave 3. A mandatory `gpt-6.3-astra` (`high`)
> acceptance audit runs on merged `release/0.1.0` before release or push. No measured benchmark
> numbers are published yet.

## Problem

Native skill discovery dumps every skill's name and description into the model's context across
every turn. As a skill library grows, irrelevant metadata burns tokens, degrades selection accuracy,
and forces you to copy or symlink skills across multiple harnesses. Leaving discovery up to the
model alone is unreliable: agents forget the catalog exists, miss task shifts, or re-load the same
instructions repeatedly.

## Solution

`skill-issue` is an **external stateful runtime for continuous dynamic skill activation** — not a
marketplace, not a meta-skill, and not a separate vector database or daemon.

It ships as a single static Rust binary (`skill-issue`) with embedded SQLite (WAL + FTS5) and a
single `/v1/systemone` scoring protocol. One core serves both **push** and **pull** over the same
registry, context tracker, and session delivery state:

- **Push (native harness hooks):** evaluates conversational context and project context
  (`AGENTS.md`, `README.md`) as the task evolves and injects compact, deduplicated recommendations
  (stable ID, short reason, load instruction) — never dumping full `SKILL.md` bodies automatically.
- **Pull (stdio MCP and CLI JSON):** delivers the full, unmodified original `SKILL.md` and linked
  resources (`references/`, `scripts/`, `assets/`) when the agent chooses to load a skill, and
  records confirmed delivery so the same version is not recommended again.

## Concrete walkthrough (before / after)

> **Illustrative (pre-`v0.1.0`).** This snippet illustrates the intended contract, not a measured
> run. Real captured baseline-vs-enabled runs, pinned fixtures, commands, logs, and a short
> recording will replace it at the `v0.1.0` RC demo capture gate.

**Before (native catalog discovery):**

```text
Turn 1: Prompt context includes all skill names + descriptions from the library.
        User: "Refactor our SQLite migration retry logic."
        Agent either scans dozens of unrelated descriptions or forgets to load a skill.

Turn 2: User: "Now tighten the boundary tests."
        Agent keeps carrying the full static catalog and misses the new testing workflow.
```

**After (`skill-issue` push + pull):**

```text
Turn 1: User: "Refactor our SQLite migration retry logic."
        Hook (push) injects a compact recommendation:
          skill-issue: 1 relevant skill
          - sqlite-migrations (v3f9a1c): transactional retry and WAL safety rules
            Load via MCP `load(id="sqlite-migrations")` or `skill-issue skills load sqlite-migrations`

        Agent calls MCP `load("sqlite-migrations")` -> receives full original SKILL.md + resource index.
        Delivery state records (session_id, sqlite-migrations, v3f9a1c) = delivered.

Turn 2: User: "Keep going, add a backoff helper."
        Hook (push) emits nothing: sqlite-migrations is already delivered for this version and generation.

Turn 3: User: "Now tighten the boundary tests."
        Context shifts -> hook recommends the testing skill without re-advertising sqlite-migrations.
```

## Quick start

> First tagged release is **`v0.1.0`**. Installation commands below document the verifiable
> supply-chain paths once `v0.1.0` ships.

### 1. Install (verifiable, no curl-to-shell requirement)

| Method | Command |
| --- | --- |
| From source (locked, once `v0.1.0` is tagged) | `cargo install --git https://github.com/izevg/skill_issue --tag v0.1.0 --locked --bin skill-issue skill-issue-cli` |
| Release archive + checksum | Download one platform archive and `SHA256SUMS` from [Releases](https://github.com/izevg/skill_issue/releases), then use the command below. |
| GitHub attestation | `gh attestation verify 'skill-issue-<platform>.<extension>' --repo izevg/skill_issue` |

Use the downloaded filename in both commands and run the checks from the download directory.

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

`skill-issue` uses a **single `/v1/systemone` wire protocol** for semantic/coherence scoring.
Both environment variables are **mandatory** at startup, `doctor`, CLI, and MCP initialization:

```sh
export SYSTEMONE_MODEL_URL="http://127.0.0.1:8080/v1/systemone"
export SYSTEMONE_MODEL_PIN="<pinned-model-identifier>"
```

If your scoring backend speaks a different API (for example, OpenRouter), run an external proxy in
front of it that exposes `/v1/systemone`. The scorer receives only minimized, policy-approved
context. By default, the policy excludes secrets, credentials, private repository dumps, and raw
full conversation history. Sharing additional context requires explicit operator opt-in and
remains subject to minimization. Live hook transport, timeout, and index failures follow the
[Assist outcomes below](#assist-and-strict-outcomes).

### 3. Verify, index, and attach a harness

```sh
skill-issue doctor                  # validate env, SQLite WAL+FTS5, cache, and skill roots
skill-issue index refresh           # incrementally index ~/.agents (or configured roots)
skill-issue setup --detect          # inspect installed harnesses without touching configs
skill-issue setup codex             # or: antigravity (first live integration targets)
skill-issue skills lookup "sqlite retry migration"
```

Setup merges idempotently, creates a backup before its first edit, and preserves existing Hookah,
Horon, Orca, and user hooks. All user configuration lives centrally in
`~/.config/skill-issue/config.toml` (`$XDG_CONFIG_HOME/skill-issue/config.toml` on Unix/macOS,
`%APPDATA%\skill-issue\config.toml` on Windows). Global settings (`[scorer.invocation]`,
`[scorer.privacy."<endpoint_key>"]`, `[update]`) sit at the top level, while
`[projects."<canonical_repo_path>"]` holds additive project roots and tightening-only overrides.
`skill-issue` never creates or reads config files inside user project repositories.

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
# tightening-only overrides and additive project roots (never loosens limits or [update])
```

## Unified `~/.agents` skill library governance

- **Single authoritative catalog:** point `skill-issue` at one or more explicitly configured
  trusted roots (including `~/.agents`). No duplicate copies or competing per-harness libraries.
- **Full Agent Skills format:** indexes `SKILL.md`, frontmatter, `references/`, `scripts/`, and
  `assets/` with stable skill IDs and content fingerprints.
- **Safe containment:** validates canonical paths, handles trusted symlinks safely, rejects
  traversal escapes, enforces size limits, and diagnoses duplicate IDs, malformed frontmatter, and
  broken/cyclic symlinks.
- **Guided repair:** The runtime and indexer treat originals under `~/.agents` and other trusted
  roots as strictly read-only. Diagnostics and proposed patches cover frontmatter, structure, and
  bilingual (RU/EN) keywords. An explicit operator invocation of
  `skill-issue library repair --apply` is the only opt-in write path. It saves a durable backup of
  the original contents outside the cache before applying changes.
- **Reversible discovery mode:** excluding leaf skills from native harness discovery is an explicit,
  reversible opt-in. Default setup never deletes or moves your existing skills.
- **No script execution:** `skill-issue` reads and delivers procedural knowledge; executing scripts
  remains the responsibility of the target harness and its permission model.

## Harness & plugin compatibility

Full protocol details, event names, feedback channels, and limitations live in
[`docs/harness/matrix.md`](docs/harness/matrix.md).

| Harness / Integration | Phase | Role |
| --- | --- | --- |
| Codex CLI | Phase 1 (primary target) | Native hooks (`SessionStart`, `UserPromptSubmit`, compaction/load) + stdio MCP |
| Antigravity CLI (`agy`) | Phase 1 (primary target) | Native hooks (`SessionStart`, `PreInvocation`, tool events) + stdio MCP |
| Orca | Phase 1 (companion) | Runs alongside hosted harness adapters; preserves existing Hookah/Orca hooks |
| Claude Code | Planned adapter | Command hooks + stdio MCP after Phase 1 live verification |
| Cursor | Planned adapter | Command hooks + stdio MCP after Phase 1 live verification |
| Qoder | Planned adapter | Command hooks + stdio MCP after Phase 1 live verification |
| ZCode | Planned adapter | Command hooks + stdio MCP after Phase 1 live verification |
| Kimi Code | Planned adapter | Command hooks (beta upstream) + stdio MCP after Phase 1 live verification |
| opencode | Planned adapter | Companion plugin + stdio MCP after Phase 1 live verification |
| Hermes Agent | Planned adapter | Companion plugin + stdio MCP after Phase 1 live verification |
| Pi | Planned adapter | Companion extension + stdio MCP after Phase 1 live verification |
| OpenClaw | Planned adapter | Companion plugin + stdio MCP after Phase 1 live verification |
| T3 Code | Planned companion | Dashboard/workflow integration via hosted harness hooks |
| VS Code / Cursor | Planned companion | Editor panel integration via hosted harness hooks |

## Formal verification (Lean 4 + Z3/Z3py + Specular TLC)

Formal verification is a **mandatory prerequisite before product code merges**. Wave 2 / 2.5
proofs and model checks under `formal/lean/`, `formal/z3/`, and `formal/specular/` are landed and
verified through the unified runner `bash .github/scripts/verify-formal.sh`:

- **Lean 4:** `lake build` with **0 `sorry`** and **0 custom axioms** (only `propext`,
  `Classical.choice`, `Quot.sound`). Verifies **48 theorems** (delivery honesty, deduplication per
  `(session_id, skill_id, version, generation)`, event idempotency, scope isolation, stale
  invalidation, plus `ReadGuard`/`TouchSet` `THM-RG-01`..`03` and `InvocationGovernor`
  `THM-GOV-01`..`02` in
  `formal/lean/SkillIssueFormal/Governor/{Model,ReadGuardTheorems,GovernorTheorems,LedgerTheorems}.lean`).
- **Z3 / Z3py:** `uv run --with z3-solver python formal/z3/verify.py` (manifest-driven Z3py
  obligations plus declaration-only SMT-LIB2 models returning `unsat`). Verifies **33 SMT
  obligations (`unsat`) across 5 models**, **27 Z3py theorems (`unsat`)**, **32 negative controls
  (`sat`)**, and **4 positive witnesses (`sat`)**, including
  `formal/z3/governor/{governor.smt2,governor_proofs.py,read_guard_proofs.py}` (`THM-RG-01`..`03`,
  `THM-GOV-01`..`02`).
- **Specular (TLA+/TLC):** `bash formal/specular/run_tlc.sh`. Model-checks concurrent session,
  compaction, atomic-lease circuit-breaker, guarded-patch, and invocation-governor state transitions
  under Java 21 (`temurin-21`) across **4 TLA+ models / 5 positive TLC configs / 6 negative-control
  fault configs**, including
  `formal/specular/governor/{InvocationGovernor.tla,InvocationGovernor.cfg,InvocationGovernorStaleDebitFault.cfg,InvocationGovernorFilteredReadFault.cfg}`.

See [`docs/recipes/formal-verification.md`](docs/recipes/formal-verification.md) for the full
traceability matrix and commands.

## Evaluation & benchmarks

> **Honest pre-release status:** `skill-issue` has **no measured benchmark numbers yet**. We do
> not publish estimated or synthetic performance figures as results.

The evaluation protocol in [`docs/benchmarks/`](docs/benchmarks/methodology.md) compares three
arms on fixed replay scenarios and holdout tasks:

1. Native skill discovery (baseline catalog in prompt).
2. Clean-room baseline scoring anchor (`E1`, see [`docs/arch/baseline-scoring.md`](docs/arch/baseline-scoring.md)).
3. Runtime extensions, accepted only when they prove measurable gains (negative results published).

### Reproduction controls

Published benchmark reports must lock and disclose:

- **Pinned environment:** model identifier, harness version, `skill-issue` commit/tag, and fixture
  versions.
- **Explicit budgets and cache state:** latency/token/candidate caps and cold vs warm cache runs.
- **Repeated isolated runs:** report full distributions (e.g., p50/p95/spread) across independent
  isolated runs — never best-of-1 results.
- **Reproducible evidence:** publish raw run outputs alongside exact runnable commands.

Measured-results tables stay empty until real runs satisfy these controls.

Planned metrics:

| Category | Metrics |
| --- | --- |
| Total token cost | Static catalogs + recommendations + tool calls + loaded `SKILL.md`/references + scorer tokens + repeat loads |
| Routing quality | Recall@K, precision@K, MRR/nDCG, false activation rate, abstention quality, cross-lingual retrieval |
| Session behavior | Duplicate rate, confirmed delivery rate, task-shift detection latency, stale retention, compaction recovery |
| Performance | Cold/warm p50/p95 hook latency, SQLite index size, incremental refresh time, cache hit rate, outage behavior |
| End-task outcome | Acceptance test pass rate (loading a skill is not treated as proof of quality) |

## Assist and Strict outcomes

Foreground hook evaluation uses configurable latency, token, and candidate budgets. **Assist**
is the live-hook policy. Transport failures, timeouts, and a missing or corrupt index trip the
circuit breaker and fail open. The agent continues without fabricated scores. Diagnostics carry
`reason`, `scope`, `version`, and `degraded` on `stderr` or in protocol-defined diagnostic fields.
Protocol `stdout` carries only valid hook JSON or stdio MCP frames.

**Strict** applies to mandatory startup validation, including `doctor`, CLI, and MCP
initialization, and to mandatory CI merge gates. Each required check needs observed `PASS`
evidence. Missing or invalid `SYSTEMONE_MODEL_URL` or `SYSTEMONE_MODEL_PIN` yields `ERROR` and
fails initialization. Other outcomes and missing evidence also fail a mandatory Strict check.

| Outcome | Trigger | Consequence |
| --- | --- | --- |
| `PASS` | An executed check completes and satisfies its acceptance criteria | Use the verified result, including any eligible live-hook recommendations |
| `ABSTAIN` | A completed live evaluation finds no candidate eligible to recommend | Return an empty recommendation and record the evaluated decision |
| `SKIPPED` | The check never runs because an exclusion, open breaker, or exhausted pre-check budget prevents it | Record the skip reason and proceed without the omitted result in Assist. Mark the output degraded when the breaker or budget prevented evaluation |
| `TIMEOUT` | A check starts and exceeds its deadline before completing | Discard incomplete results and continue with explicit degradation in Assist |
| `ERROR` | A check fails its criteria, or invalid input, index, or transport prevents a valid result | Record the failure and continue with explicit degradation in Assist |

## Explicit limitations

- **No physical unloading of prior messages:** `skill-issue` cannot physically erase `SKILL.md`
  text already sent to the model unless the host runtime exposes a pruning API. Deactivation means
  stopping current and future recommendations.
- **Not a security sandbox:** It does not execute skill scripts, isolate credentials, restrict
  network access, or provide adversarial containment. System rules, user instructions, and host
  permissions always take precedence.
- **Single `/v1/systemone` wire protocol:** No provider-specific client protocols are bundled inside
  the binary. Using OpenRouter or another API requires an external `/v1/systemone` proxy.
- **Harness-dependent feedback semantics:** Native context injection and event coverage vary by
  harness (tracked in [`docs/harness/matrix.md`](docs/harness/matrix.md)).
- **Unstable transcript formats:** Host transcript files are not stable public contracts. When
  history is unavailable or corrupt, `skill-issue` uses available explicit context and marks the
  degradation instead of guessing.
- **Confirmed delivery requires observation:** If a host does not expose reliable read
  confirmation for native `SKILL.md` reads, `skill-issue` does not assume the skill was delivered.
- **Adaptive invocation governor & honest native reads:** Push scoring is gated by
  `InvocationGovernor` (`profile = "adaptive"`, per-turn/minute/session POST caps, debounce,
  monotone HTTP 429 `Retry-After` backoff, and disposable `scores.sqlite3` cache). Tool
  completions spend zero `/v1/systemone` calls: `ReadGuard` promotes native reads only on
  full-file candidates backed by authenticated host model-visible receipts, while `TouchSet`
  tracks bounded workspace domain bits locally until the next accepted prompt.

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

Architecture layers follow strict DDD + Clean + Hexagonal boundaries (`domain`, `application`,
`adapters`, `harness`, `setup`, `cli`). See [`AGENTS.md`](AGENTS.md#architecture-ddd--clean--hexagonal).

## Documentation

| Page / Directory | Covers |
| --- | --- |
| [`docs/index.md`](docs/index.md) | Documentation landing page and reading order by role |
| [`docs/arch/`](docs/arch/overview.md) | Architecture, DDD/Hexagonal layers, SQLite schema, baseline mapping |
| [`docs/specs/`](docs/specs/index.md) | Domain specs, `/v1/systemone` contract, MCP/CLI schemas, formal invariants |
| [`docs/harness/matrix.md`](docs/harness/matrix.md) | Harness compatibility matrix, events, feedback channels, and limits |
| [`docs/recipes/anti-slop.md`](docs/recipes/anti-slop.md) | Sloppiness Index `0` (`hookah slop --max-score 0` + `--json`), `polyscan`, Rust lints, Rule of Four |
| [`docs/recipes/testing-and-mutants.md`](docs/recipes/testing-and-mutants.md) | Canonical `team-testing` `T1`–`T9` playbook, replay corpus, cached `cargo-mutants` |
| [`docs/recipes/formal-verification.md`](docs/recipes/formal-verification.md) | Lean 4 (0 `sorry`, 0 custom axioms), Z3/Z3py, and Specular TLA+/TLC gate and traceability |
| [`docs/recipes/gitflow-and-release.md`](docs/recipes/gitflow-and-release.md) | Gitflow, Conventional Commits, `git-cliff` semver, supply chain |
| [`docs/research/`](docs/research/h2-2026-sota.md) | Literature review and external prior-art comparison |
| [`docs/benchmarks/`](docs/benchmarks/methodology.md) | Evaluation protocol, metrics, and future measured reports |
| [`docs/ru/overview.md`](docs/ru/overview.md) | Russian overview |

## Self-update (`v0.1.0+`)

Starting at `v0.1.0`, `skill-issue` checks for newer official releases non-blocking on
`SessionStart` by spawning detached `skill-issue update --background` (24-hour throttle, 1 hour
after failure; state and lock under `~/.cache/skill-issue/update/`). It downloads only from
`izevg/skill_issue` over HTTPS, verifies `SHA256SUMS` before in-memory extraction, runs a
`--version` smoke check, and replaces the binary (atomic same-filesystem rename on Unix
Linux/macOS; two-step rollback-capable `.exe.old` rename sequence on Windows). Updates are refused
automatically for `0.0.0` dev builds and package-manager directories (`~/.cargo/bin`, Homebrew,
mise, Nix). Disable all checks and installs globally via `SKILL_ISSUE_NO_UPDATE=1` or
`[update] check = false` in `~/.config/skill-issue/config.toml` (never per project). To keep
checks active and only notify once per new version (`skill-issue <ver> is available; run
skill-issue update to install it`), set `[update] auto = false`. Manual commands (`skill-issue
update` and `skill-issue update --check`) bypass the throttle and `auto = false`, while honoring
`SKILL_ISSUE_NO_UPDATE=1` and `check = false`.

## Uninstall

```sh
skill-issue uninstall --all    # remove only skill-issue entries; preserve ~/.agents and other hooks
```

Uninstalling never deletes your canonical skill library, never modifies Hookah/Horon/Orca hooks,
and preserves original config backups. Local index and cache files live under
`~/.cache/skill-issue` and can be removed separately when desired.

## Contributing

Read [`AGENTS.md`](AGENTS.md) before opening a branch or PR. It defines the binding rules for
English-only content, zero agent attribution, Conventional Commits, Gitflow (`feature/*` → squash
PR `release/X.Y.Z` → rebase PR `main`), the Rule of Four (4/8), mandatory Lean 4 + Z3/Z3py +
Specular (TLA+/TLC) proofs, Sloppiness `0` (`hookah slop --max-score 0` + `--json`), `polyscan`,
`team-testing` `T1`–`T9`, cached `cargo-mutants`, and the mandatory `gpt-6.3-astra` (`high`)
acceptance audit on merged `release/0.1.0` before release or push.

## License

[Apache License 2.0](LICENSE).
