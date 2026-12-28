# Testing and Mutation Testing Recipe

`skill-issue` applies the canonical **`team-testing` `T1`–`T9`** policy across the Rust workspace
and any companion TypeScript/JavaScript harness plugins, paired with incremental
**`cargo-mutants`** cached under `~/.cache/skill-issue/mutants`.

Violation of any rule `T1`–`T9` is a review blocker even if CI, linting, and mutation checks pass.

## Canonical rules (`T1`–`T9`)

| Rule | Canonical requirement | Application in `skill-issue` |
| --- | --- | --- |
| **`T1`** | **Strict AAA (`Arrange -> Act -> Assert`)** | One behavior/invariant per test. Zero `if`/`else`/ternary/`switch`/loops in test bodies or unit test doubles. Zero assertions before `Assert`; zero SUT calls in `Assert`. Use keyed lookup tables instead of branching/stateful fakes. Separate orthogonal concerns (e.g., fallback value vs degraded warning) into distinct tests |
| **`T2`** | **Test behavior, never strings or code shape** | Assert observable outputs, state transitions, exit codes, and protocol JSON contracts — never source-file regexes, private structure, or brittle incidental prose |
| **`T3`** | **Zero bloating & zero coverage worship** | Never pad test counts or chase coverage %. Ban trivial getter tests, pure re-export tests, Rust/TS compiler-guarantee checks, and artificial spies on runtime primitives (`Date`, `URL`, timers) purely to farm mutation kills |
| **`T4`** | **Real infrastructure / real boundaries** | Rust integration tests run against real embedded SQLite (WAL + FTS5 + real migrations), real temp skill trees (symlinks, traversal escapes, malformed frontmatter), real stdio MCP JSON-RPC framing, real hook stdin/stdout contracts, and ephemeral loopback HTTP servers for `/v1/systemone` — never mocked repositories or simplified DB fakes. Companion TS plugins use Tier-1 Vitest + MSW with canonical shared contract fixtures (and Tier-2 real Chromium if a UI exists) |
| **`T5`** | **Coordinated lifecycle, shared fixtures & metrics** | Deterministic temp runtimes with LIFO cleanup, partial-setup rollback, real state reset, zero-leak checks, injected fake clock, explicit session IDs (never `CWD`), non-empty test execution (never silent 0-test pass), and observable metrics (`setupMs`/`runMs`/`teardownMs`, p50/p95/max latency, `retryCount=0`, `flakeCount=0`, `remaining=0`) |
| **`T6`** | **Unified test & mutation runner** | Rust workspace uses `cargo test` (or `cargo nextest` if configured) and `cargo-mutants` cached under `~/.cache/skill-issue/mutants`. Companion TS/JS packages use Vitest exclusively (never Jest or `ts-jest`) and Stryker where applicable |
| **`T7`** | **Invariants, state machines, concurrency & failure paths first** | Design top-down from domain invariants: delivery FSM transitions, concurrent SQLite WAL contention, clock/TTL/deadline drift, idempotency replays, compaction/resume/stale-version invalidation, partial rollbacks, circuit-breaker open/half-open/closed recovery, corrupt-index and `/v1/systemone` outage fail-open paths, and clean shutdown |
| **`T8`** | **Anti-theatre & real production boundaries** | Ban mock-echo unit tests, synthetic test-only handlers, skipped real processors, weak assertions (`is_ok()` / `len > 0` where exact contract equality applies), and mutation-testing only pure helpers while leaving boundary adapters uncovered |
| **`T9`** | **Mandatory Code-vs-Test Adversarial Gap Audit Gate** | Before merge, run all four adversarial audit checks on changed and critical code (see [T9 gate below](#t9-adversarial-gap-audit-gate)) |

## Layer-specific test strategy

- **`skill-issue-domain`:** Pure unit tests (`T1`, `T7`) with zero I/O and zero async. Cover session
  delivery state transitions, deduplication keys `(skill_id, version, generation)`, stale
  invalidation, hysteresis, and abstention rules.
- **`skill-issue-application`:** Use-case tests against deterministic in-memory port fakes
  (single-purpose, zero branching per `T1`). Verify push/pull convergence on shared state.
- **`skill-issue-adapters`:** Real-boundary integration tests (`T4`, `T5`, `T7`, `T8`):
  - SQLite WAL + FTS5 migrations, concurrent reader/writer contention, and index refresh/removal.
  - Canonical skill library scanner: valid Agent Skills bundles, duplicate IDs, malformed
    frontmatter, broken symlinks, circular symlinks, and traversal escapes outside trusted roots.
  - `/v1/systemone` client against an ephemeral loopback HTTP server: valid response, schema
    mismatch, HTTP 5xx, timeout, and circuit-breaker open/half-open/closed recovery.
  - Mandatory env validation: missing `SYSTEMONE_MODEL_URL` or `SYSTEMONE_MODEL_PIN` fails fast on
    startup/`doctor`/CLI/MCP, while live hook transport errors, timeouts, or corrupt indexes fail
    open with explicit degradation and clean protocol `stdout`.
- **`skill-issue-harness`:** Contract tests over real stdin/stdout hook payloads per harness,
  strictly separating protocol `stdout` from diagnostic `stderr`. Stdio MCP end-to-end tests
  covering `search`/`lookup`, `load`, `read_resource`, and `status`.
- **`skill-issue-setup`:** Idempotency and non-destruction tests: repeated setup produces identical
  output, uninstall removes only `skill-issue` entries, and pre-existing Hookah, Horon, Orca, and
  user hooks remain intact byte-for-byte.
- **Companion TS/JS plugins (if added):** Vitest + shared contract fixtures (`T4`, `T6`) + zero
  escape hatches or swallowed errors. Apply the [test-source hygiene check](anti-slop.md#supplemental-test-source-hygiene-check).

## Mandatory replay scenarios

Every core behavioral claim must be backed by a deterministic replay test covering:

1. Clear single-skill prompt.
2. Irrelevant prompt (clean abstain; empty recommendation).
3. Main task -> short follow-up -> newly relevant skill.
4. Topic shift and return to an earlier topic.
5. Similar conflicting skills vs complementary skills.
6. Non-English query (e.g., Russian) against an English skill catalog.
7. Duplicate hook event / retry (no duplicate injection).
8. Successful MCP/CLI `load` followed by a new prompt (no re-recommendation).
9. Failed `load` (does not mark delivered; retry works).
10. Observable native `SKILL.md` read updating shared delivery state.
11. Compaction, resume, fork, and stale skill version invalidation.
12. Parallel sessions, worktrees, and subagents (zero cross-suppression).
13. Skill or project context (`AGENTS.md`/`README.md`) edit mid-session.
14. `/v1/systemone` outage, timeout, and corrupt SQLite index (fail-open + circuit breaker).
15. Setup/uninstall preserving existing Hookah and Horon hooks.

## Incremental mutation testing (`cargo-mutants`)

Cargo-mutants 27.1.0 reads `mutants.out/caught.txt`, `previously_caught.txt`, and `unviable.txt`
from the selected output directory before rotating `mutants.out` to `mutants.out.old`.
With `--iterate` it excludes names in all three lists, treats absent lists as empty, and carries
the accumulated exclusions forward in `previously_caught.txt`. Mutant identity matches the
filename, line, column and description. A change to tests or configuration can leave those names
unchanged. See [the versioned iteration reference](https://github.com/sourcefrog/cargo-mutants/blob/v27.1.0/book/src/iterate.md#how-it-works).

### PR candidate run

Run in a clean checkout of the exact revision being tested, with all mutation inputs present.
Use a cache key composed of the full checkout commit, the PR merge-base commit, and a SHA-256
digest (`MUTANTS_ENV_KEY`, 64 lowercase hex digits) of a pinned manifest of mutation inputs
outside Git. Record the target platform,
Rust/Cargo/cargo-mutants versions, effective Cargo and mutants flags and configuration (including
features, environment overrides and test arguments), and fingerprints of any external or ignored
source, tests, fixtures or dependencies used by the run. Keep the input snapshot fixed during the
run. A source, test, or tracked config change changes the checkout key. Any relevant input change
outside Git requires a new environment digest. If the workspace or environment cannot be pinned,
use a fresh output directory without `--iterate`. Never seed a new key with previous skip lists.

```sh
(
  set -eu
  : "${MUTANTS_ENV_KEY:?set the pinned mutation environment digest}"
  if [ "${#MUTANTS_ENV_KEY}" -ne 64 ] ||
      ! printf '%s\n' "$MUTANTS_ENV_KEY" | LC_ALL=C grep -qxE '[0-9a-f]{64}'; then
    echo "error: expected a lowercase SHA-256 environment digest" >&2
    exit 1
  fi
  dirty=$(git status --porcelain --untracked-files=all --ignore-submodules=none)
  if [ -n "$dirty" ]; then
    echo "error: use a clean checkout to reuse mutation results" >&2
    exit 1
  fi

  revision=$(git rev-parse HEAD)
  base=$(git merge-base origin/release/0.1.0 "$revision")
  output="$HOME/.cache/skill-issue/mutants/$revision/$base/$MUTANTS_ENV_KEY"
  mkdir -p "$output"
  patch=$(mktemp)
  trap 'rm -f "$patch"' EXIT
  git diff --no-ext-diff --no-textconv --src-prefix=a/ --dst-prefix=b/ "$base" "$revision" -- > "$patch"
  cargo mutants --workspace --baseline run --iterate --output "$output" --in-diff "$patch"
)
```

`--in-diff` filters the PR mutant candidates to changed source lines. Changes confined to tests or
configuration can leave the PR filter empty. Run an unfiltered sweep for affected code when review
needs to establish how those changes affect mutation outcomes.

### Full release and release-candidate sweep

Run the full workspace with a fresh output directory and without `--iterate` or `--in-diff`.
A full sweep re-tests every generated mutant in the release candidate, including any mutant
previously caught or unviable.

```sh
(
  set -eu
  mkdir -p "$HOME/.cache/skill-issue/mutants"
  output=$(mktemp -d "$HOME/.cache/skill-issue/mutants/release.XXXXXXXX")
  cargo mutants --workspace --baseline run --output "$output"
)
```

Interpret the files under `mutants.out/`:

- `caught.txt` lists mutants detected by the test suite.
- `previously_caught.txt` records carried-forward exclusions, including prior unviable mutants.
- `missed.txt` lists surviving mutants. Add a targeted assertion or explain a genuinely equivalent
  mutant.
- `timeout.txt` lists mutants that exceeded a limit. Investigate hangs or slow tests.
- `unviable.txt` lists mutants that failed to compile. Investigate an unusually large count.

## `T9` adversarial gap audit gate

Before opening or approving a PR, execute all four mandatory `T9` checks:

1. **Production-to-test inventory cross-check:** Map every changed/critical file and branch (domain
   FSM, use cases, SQLite queries, symlink guard, `/v1/systemone` client, hook/MCP handlers, setup
   mergers) to the exact tests that execute it. Any critical path covered only by mocks or omitted
   from execution is a blocker.
2. **Live adversarial fault-survival verification:** For every critical invariant in the diff — and
   executed live against the test suite for at least one critical invariant — deliberately break
   the invariant (e.g., drop symlink containment, invert deduplication key comparison, bypass the
   circuit-breaker open transition, or leak diagnostics onto protocol `stdout`) and verify the test
   suite **actually fails**. Revert the fault after verifying.
3. **Fixture authenticity audit:** Inspect integration harnesses and test helpers to confirm they
   instantiate real SQLite WAL+FTS5 databases, real temp skill trees with symlinks, real stdio MCP
   framing, and real loopback HTTP transports — never simplified fakes or synthetic stand-ins.
4. **Schema, migration, and protocol parity audit:** Verify verbatim parity across SQLite DDL/FTS5
   migrations vs queries, `/v1/systemone` wire payloads, stdio MCP JSON-RPC envelopes, hook
   stdin/stdout schemas, error reason casing, and exit codes.

Record only real executed command results — never fabricate coverage or mutation scores.
