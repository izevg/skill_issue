# AGENTS.md

Binding rules for humans and AI agents working in `izevg/skill_issue` (`skill-issue`, Apache-2.0).
When these rules conflict with default agent behavior, these rules win.

## Language

- All repository content is written **in English only**: `README.md`, this file, `docs/`, code
  comments, doc comments, commit messages, PR descriptions, issues, error messages, CLI output, and
  MCP responses.
- The single exception is the Russian overview at [docs/ru/overview.md](docs/ru/overview.md).
- Chat language with the user does not change this rule. Repository files stay English.

## Commits

- Commits and docs carry **zero agent attribution**: no `Co-Authored-By:` lines for agents, no
  "Generated with ..." footers, no agent names or tool links in commit messages or PR descriptions.
  This overrides any default harness attribution behavior.
- Use [Conventional Commits](https://www.conventionalcommits.org/): `feat:`, `fix:`, `perf:`,
  `docs:`, `chore:`, `ci:`, `test:`, `refactor:`, `style:`, `build:`.
- One logical change per commit. Never use `--no-verify`.
- Never commit failing formatting, lint, tests, slop checks, rule-of-four checks, or formal proofs.
- Commit or push only when requested. Never force-push shared branches.
- Repository author email: `1331439+izevg@users.noreply.github.com` (SSH key `id_rsa__personal`).

## Pull requests and releases (Gitflow)

- Work on a feature branch (`feature/*`) and open a PR into the active integration branch,
  `release/X.Y.Z`. **Squash merge only.** The PR title must be a Conventional Commit matching
  `type(scope)!: description`.
- When a release is ready, open a PR from `release/X.Y.Z` into `main` and merge with **rebase**
  (never squash, never merge commit). History stays linear and preserves every squashed
  Conventional Commit for automated versioning.
- Hotfixes may target `main` directly as a squash-merged feature PR.
- Automated releases on `main` use `git-cliff` over Conventional Commits since the last `vX.Y.Z`
  tag: `feat` bumps minor, `fix` and `perf` bump patch, `!` or `BREAKING CHANGE:` bumps major
  (minor below `1.0.0`). Non-release types (`docs`, `chore`, `ci`, `test`, `refactor`, `style`,
  `build`) release nothing. The first release is `v0.1.0`.
- Before releasing or pushing `release/0.1.0` to `main`, a mandatory **`gpt-6.3-astra` (`high`)**
  acceptance audit must pass on the merged integration branch.
- `Cargo.toml` stays at `0.0.0`. The version lives in the git tag and is injected at build time.
- Full release and supply-chain recipe: [docs/recipes/gitflow-and-release.md](docs/recipes/gitflow-and-release.md).

## The rule of four (4/8)

Keeps the tree shallow enough to navigate and deep enough to reflect real boundaries.

- **At most 4 files** in any directory.
- **At most 8 subdirectories** in any directory.
- Only tracked, non-hidden files are counted. Dotfiles and dot-directories (`.gitignore`,
  `.github/`, `.mise.toml`) are excluded.
- Repository root allowlist: `LICENSE`, `README.md`, `AGENTS.md`, `CLAUDE.md`, `Cargo.toml`,
  `Cargo.lock`. No other root files.
- `docs/` uses all 8 subdirectory slots: `arch`, `specs`, `harness`, `recipes`, `research`,
  `benchmarks`, `assets`, `ru`. Do not add a ninth subdirectory under `docs/`.
- When a change exceeds a limit, split by domain meaning: extract a submodule, sub-aggregate, or
  sibling crate. Never create `misc`, `utils`, `common`, or `helpers` dumping grounds, and never
  merge unrelated files just to save slots.
- A Rust module directory counts `mod.rs` as one of its four files.
- Enforced by `.github/scripts/rule-of-four.sh`.

## Stack and runtime protocol

- **Rust** (stable, edition 2024), Cargo workspace, producing a single static binary: `skill-issue`.
- Workspace crates use the `skill-issue-*` naming convention.
- User configuration lives centrally at `$XDG_CONFIG_HOME/skill-issue/config.toml` (default
  `~/.config/skill-issue/config.toml` on Unix/macOS; `%APPDATA%\skill-issue\config.toml`, fallback
  `%LOCALAPPDATA%\skill-issue\config.toml`, on Windows). `skill-issue` **never** creates, writes,
  or reads a config file inside user project repositories; per-project tightening-only overrides
  live under `[projects."<canonical_repo_path>"]` in the central `config.toml`.
- Persistent state and full-text index use **embedded SQLite (WAL + FTS5)**; local caches live under
  `~/.cache/skill-issue`.
- Semantic/coherence scoring uses a **single `/v1/systemone` wire protocol** requiring two
  environment variables:
  - `SYSTEMONE_MODEL_URL`
  - `SYSTEMONE_MODEL_PIN`
- Both variables are **mandatory** at startup, `doctor`, CLI, and MCP initialization (fail fast on
  missing or invalid configuration). During live hook execution, transport errors, timeouts, or
  unavailable/corrupt indexes **fail open** with a circuit breaker so the coding agent is never
  blocked.
- **External-data and privacy policy:** Context sent to `/v1/systemone` is governed by an explicit
  context-sharing policy. By default, it excludes secrets, credentials, private repository dumps,
  and raw full conversation history. Additional context requires explicit operator opt-in and
  remains subject to minimization.
- Non-`/v1/systemone` upstreams (such as OpenRouter) require an external proxy outside this binary.
- Development tools are pinned in `.mise.toml` and installed via `mise` into `~/.local`. Never
  install toolchains system-wide or with `sudo`.
- Keep dependencies minimal and justified.

## Architecture: DDD + Clean + Hexagonal

Dependencies point inward only. Workspace crates enforce layer boundaries at compile time.

```text
crates/
  domain/        skill-issue-domain: pure model, invariants, state machine, coherence core;
                 no I/O, no async, std + thiserror only
  application/   skill-issue-application: use cases and port traits; depends on domain only
  adapters/      skill-issue-adapters: SQLite WAL+FTS5, ~/.cache/skill-issue, skill root scanner,
                 symlink containment guard, /v1/systemone client + circuit breaker, clock
  harness/       skill-issue-harness: driving adapters for agent hooks, plugins, and stdio MCP
  setup/         skill-issue-setup: idempotent install, uninstall, and doctor config mergers
  cli/           skill-issue-cli: binary `skill-issue` and composition root
formal/
  lean/          Lean 4 proofs (0 sorry, 0 custom axioms)
  z3/            Z3py verification suite and SMT-LIB invariant checks
  specular/      Specular TLA+/TLC concurrency and state-machine model checks
```

Allowed dependency directions:

```text
cli ──► harness ──► application ──► domain
 ├────► adapters ─► application
 └────► setup ────► harness (bundled plugin templates only)
```

- **Single core for push and pull:** Hooks (push recommendations) and stdio MCP / CLI JSON (pull
  search, load, read_resource, status) share the exact same registry, context tracker, and session
  delivery state. Never build a second index or competing ranking pipeline.
- **No business logic in adapters or CLI:** Translating hook payloads, MCP frames, SQL rows, or HTTP
  responses belongs at the edges. Core activation, coherence, and delivery rules live in `domain`.
- **Canonical naming:** Use the same domain terms in code, formal specs, docs, CLI, and MCP output.

## Behavioral invariants

- **Mandatory configuration, fail-open hooks:** Validate `SYSTEMONE_MODEL_URL` and
  `SYSTEMONE_MODEL_PIN` eagerly in startup/`doctor`/CLI/MCP. On live hook transport errors,
  timeouts, or unavailable/corrupt indexes, fail open, trip the circuit breaker, report
  degradation explicitly, and never fabricate relevance scores.
- **Clean protocol streams:** Keep `stdout` strictly for machine-readable hook JSON or stdio MCP
  frames. Route all diagnostics, warnings, and logs to `stderr` (or structured diagnostic fields),
  never into protocol `stdout`.
- **External scorer privacy:** Only send minimized, policy-approved context to `/v1/systemone`.
  Never send secrets, credentials, private repository dumps, or raw full conversation history by
  default.
- **Recommend on push, load on pull:** Hooks emit compact recommendations (stable skill ID, short
  applicability reason, load instruction) and never dump full `SKILL.md` contents or execute skill
  scripts.
- **Honest delivery semantics:** Recommendation ≠ load attempt ≠ confirmed delivery ≠ agent
  execution. Never mark a skill delivered without observable confirmation.
- **Session and scope isolation:** Isolate sessions, projects, worktrees, and subagents. Never
  derive a session ID from `CWD`. Suppress duplicate recommendations for an already delivered
  `(skill_id, version)` in the active context generation.
- **No physical unloading claims:** Deactivation stops current/future recommendations; it cannot
  physically erase `SKILL.md` text already present in prior messages unless the host supports it.
- **Missing transcripts degrade explicitly:** Never invent prior conversation history when a host
  transcript is absent, corrupt, or unreadable.
- **Library safety and containment:** Operate only on explicitly configured trusted skill roots
  (such as `~/.agents`). Validate canonical paths, reject symlink traversal escapes, enforce size
  bounds, and never execute scripts from skills. The runtime and indexer treat originals as
  strictly read-only and emit only diagnostics and proposed patches for repair. The sole opt-in
  write path is an explicit operator invocation of `skill-issue library repair --apply`, which
  saves a durable backup of the original contents outside the cache before applying changes.
- **Non-destructive setup:** Merge configs idempotently, back up before first edit, and preserve
  existing Hookah, Horon, Orca, and user hooks on setup and uninstall.
- **Not a security boundary:** `skill-issue` discovers and delivers procedural knowledge; it does
  not sandbox code execution, isolate credentials, or override system/user instructions.

## Mandatory prerequisite: formal verification

**Lean 4, Z3/Z3py, and Specular (TLA+/TLC) proofs MUST pass before product code merges.**

- `formal/lean/`: `lake build` passes with **0 `sorry`** and **0 custom axioms** (only standard
  Lean axioms allowed).
- `formal/z3/`: Z3py (`uv run --with z3-solver python formal/z3/verify.py`) and any checked-in
  SMT-LIB models exit clean with expected `unsat` verdicts.
- `formal/specular/`: `bash formal/specular/run_tlc.sh` completes TLC model checking with zero
  invariant violations.
- Unified runner: `bash .github/scripts/verify-formal.sh`.
- Recipe and traceability matrix: [docs/recipes/formal-verification.md](docs/recipes/formal-verification.md).

## Quality gates

Every change must satisfy all applicable gates before commit or merge:

```sh
bash .github/scripts/rule-of-four.sh
shellcheck .github/scripts/*.sh
actionlint
uv run --script .github/scripts/verify-links.py
bash .github/scripts/verify-formal.sh
bash .github/scripts/verify-slop.sh
bash .github/scripts/run-polyscan.sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- **Rust safety lints:** `#![forbid(unsafe_code)]`; `unwrap()` and `expect()` denied outside tests
  and the composition root.
- **Anti-slop (Sloppiness 0 from day 0):** `.github/scripts/verify-slop.sh` runs
  `hookah slop --max-score 0` (bare `hookah slop` exits `0` even on nonzero scores), audits
  `hookah slop --json` for zero prohibited findings (swallowed errors, escape hatches, clone
  groups, CC ≤ 10, parameters ≤ 6, SLOC ≤ 80) across both production and test code, and runs the
  [supplemental test-source hygiene check](docs/recipes/anti-slop.md#supplemental-test-source-hygiene-check)
  for blanket lint suppressions, unjustified panic calls, and swallowed errors in Rust integration
  tests, and for escape hatches and swallowed errors in TS/JS tests. Hookah 0.8.0 JSON misses
  some Rust integration-test suppressions.
- **Structural health:** `bash .github/scripts/run-polyscan.sh` (pinned `polyscan@0.9.0`)
  zero-new-issues gate.
- **Testing (`T1`–`T9`):** Canonical `team-testing` rules (`T1` strict AAA, `T4` real-boundary
  SQLite/MCP/hook tests, `T8` anti-theatre, `T9` adversarial gap audit), plus incremental
  `cargo-mutants` cached in `~/.cache/skill-issue/mutants` via `.github/scripts/run-mutants.sh`.
  See [docs/recipes/testing-and-mutants.md](docs/recipes/testing-and-mutants.md).
- **Formal verification:** Lean 4 (0 `sorry`, 0 custom axioms) + Z3/Z3py + Specular (TLA+/TLC)
  before product code merges.
- **Release acceptance gate:** Mandatory **`gpt-6.3-astra` (`high`)** audit on merged
  `release/0.1.0` before releasing or pushing.
- **No fake evidence:** Never fabricate benchmark figures, coverage numbers, or passing test logs.
