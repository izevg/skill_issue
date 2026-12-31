# Anti-Slop and Structural Health Recipe

`skill-issue` enforces **Sloppiness Index = `0` from day 0**. Complexity, duplication, low-value
comments, and safety escapes must never enter the codebase. Clean up touched code in the same
change — never defer hygiene to a future cleanup sprint.

## Core tools and gates

| Gate | Command | Pass criteria |
| --- | --- | --- |
| Combined slop + JSON + hygiene | `bash .github/scripts/verify-slop.sh` | Exit `0` (score `0`, `0` JSON findings, clean scan) |
| Sloppiness analyzer (changed) | `hookah slop --changed --max-score 0` | Exit `0` (score `0`); bare `hookah slop` exits `0` even on nonzero scores |
| Sloppiness analyzer (full) | `hookah slop --max-score 0` | Exit `0` (score `0`) on all production code |
| Sloppiness findings (prod + tests) | `hookah slop --json` | Zero prohibited findings across **both** production and test files |
| Test-source hygiene | [Clippy and source audit](#supplemental-test-source-hygiene-check) | Zero unresolved test-source violations |
| Structural health | `bash .github/scripts/run-polyscan.sh` | Exit `0` (`polyscan@0.9.0` check, zero violations) |
| Rule of Four (4/8) | `bash .github/scripts/rule-of-four.sh` | Exit `0` (`rule of four: ok`) |
| Doc links and anchors | `uv run --script .github/scripts/verify-links.py` | Exit `0` (`0` broken relative links or anchors) |
| Shell and workflow lint | `shellcheck .github/scripts/*.sh && actionlint` | Exit `0` |
| Rust formatting | `cargo fmt --all --check` | Zero diff |
| Rust lints | `cargo clippy --workspace --all-targets -- -D warnings` | Zero warnings |

Project Hookah configuration lives in `.hookah.toml` (`[policy] mode = "strict"`,
`[shell_guard] enabled = true`, `[slop] mode = "block"`, `profile = "default"`). Only valid
Hookah 0.8.0 schema keys are placed in `.hookah.toml`; `--max-score 0` is enforced via
`.github/scripts/verify-slop.sh`.

Run these checks before every commit and pull request.

> **Why `--max-score 0` and `--json` are both mandatory:** Bare `hookah slop` always exits `0`
> even when the Sloppiness Index is above `0`, and the default text summary scores production files
> only. Passing `--max-score 0` turns score regressions into hard failures. Audit the JSON findings
> and complete the supplemental source check for test patterns Hookah 0.8.0 misses.

## `hookah slop` dimensions and thresholds

The native Rust sloppiness analyzer scores production source from `0` to `100` (lower is better)
across four weighted dimensions:

| Dimension | Weight | What counts against the score |
| --- | ---: | --- |
| Complexity Erosion | 45% | Functions exceeding `max_cc` (`CC > 10`), weighted by `CC * sqrt(SLOC)` |
| Duplication | 25% | Type-2 duplicated blocks (Rabin–Karp token matching across files) |
| AI Hygiene | 15% | Banner dividers, step-by-step narration comments, dense chatter comments |
| Safety Escapes | 15% | Unchecked casts, blanket suppressions, `unsafe`, swallowed errors (weighted `2×`) |

Hard thresholds for all new and refactored functions (production **and** test helpers):

- Cyclomatic complexity: **CC ≤ 10**
- Parameters per function: **≤ 6** (group cohesive inputs into typed value objects only when they
  represent a genuine domain concept, never arbitrary `Options` bags)
- Function length: **≤ 80 SLOC**
- Duplication: **0** copy-pasted clone groups (extract shared domain or adapter helpers in the
  correct layer)
- Safety escapes: **0** `escape-hatch`, **0** `swallowed-error`

## Rust-specific bans

- `#![forbid(unsafe_code)]` at crate roots.
- Deny `unwrap()` and `expect()` outside tests and the composition root (`skill-issue-cli`).
- No `let _ = ...;` that silently discards a fallible `Result` carrying a real failure mode.
  Propagate typed errors with `thiserror`, map explicitly to a domain outcome (e.g., `Degraded`),
  or emit structured diagnostics where fail-open fallback is part of the contract.
- No broad `#[allow(clippy::all)]` or blanket lint suppressions to silence warnings. Narrow
  attributes require an explicit invariant comment explaining why the compiler cannot prove it.
- Keep `domain` free of I/O, async runtimes, and unnecessary dependencies (`std` + `thiserror` only).

## TypeScript / companion plugin bans

Where companion harness plugins use TypeScript/JavaScript:

- Zero `as any`, `@ts-ignore`, `@ts-expect-error`, or unchecked boundary casts. Parse and validate
  payloads at the protocol edge.
- Zero empty `catch {}` blocks or swallowed promises.

## Comment hygiene

- Remove generic narration comments that restate the next line, decorative section banners, and
  stale TODOs.
- Keep comments that explain *why*: protocol invariants, concurrency assumptions, safety bounds,
  circuit-breaker transitions, and references to formal theorems or specs.
- All code comments and doc comments must be in English.

## Rule of Four (4/8) guide

Every tracked, non-hidden directory must satisfy:

- **At most 4 files** (counting `mod.rs` inside Rust module directories).
- **At most 8 subdirectories**.
- Root allowlist: `LICENSE`, `README.md`, `AGENTS.md`, `CLAUDE.md`, `Cargo.toml`, `Cargo.lock`.
- Dotfiles and dot-directories (`.gitignore`, `.github/`, `.mise.toml`) are
  not counted.

When a directory hits 4 files or 8 subdirectories:

1. Group related files into a meaningful sub-aggregate or submodule.
2. Never create `misc`, `utils`, `common`, or `helpers` dumping grounds.
3. Never merge unrelated files just to stay under 4.
4. Never create pass-through wrappers (`service -> manager -> helper`).
5. Re-run `bash .github/scripts/rule-of-four.sh` after moving or adding tracked files.

## Test and fixture hygiene

Anti-slop applies **equally** to unit tests, integration suites, replay fixtures, and harnesses:

- Zero swallowed errors and zero escape hatches in test code.
- Extract deterministic shared builders and boundary test runtimes instead of copy-pasting mock
  payloads across specs.
- Never game complexity metrics by splitting one tangled function into `_step1`..`_step5` sharing
  mutable state. Extract pure parsers, validators, value objects, or cohesive boundary adapters.

### Supplemental test-source hygiene check

Hookah 0.8.0 JSON omits some Rust integration-test suppressions. Run workspace Clippy with
`--all-targets`, review source candidates with the scan below, and record zero unresolved
violations. Inspect test and fixture diffs as well, including multiline constructs, inline Rust
tests, custom test targets, and TS/JS test helpers. A candidate scan can miss semantic cases.

```sh
(
  set -eu
  scan_candidates() {
    rc=0
    git grep -nE "$@" || rc=$?
    [ "$rc" -le 1 ]
  }

  scan_candidates '(allow|expect|cfg_attr)[[:space:]]*\(|\.(unwrap|expect|ok)[[:space:]]*\(|let[[:space:]]+_|Err[[:space:]]*\(|Result::ok' \
    -- '*.rs'
  scan_candidates 'as[[:space:]]+(any|unknown)|@ts-(ignore|expect-error|nocheck)|(^|[^[:alnum:]_])(catch|void)([^[:alnum:]_]|$)' \
    -- '*.ts' '*.tsx' '*.mts' '*.cts' '*.js' '*.jsx' '*.mjs' '*.cjs'
)
```

- **Rust integration tests and fixtures:** The automated gate scans whole Rust attributes for
  blanket `allow` and `expect` suppressions, including multiline and conditional forms. Review
  each `unwrap()` and `expect()` for an intentional, visible test failure under the test-only
  exception. Reject discarded fallible results and error branches that suppress a real failure.
- **TS/JS tests and fixtures:** Reject unchecked casts, suppression directives, and errors
  discarded by catch blocks or promises. Inspect asynchronous calls for ignored rejections,
  including calls with no `catch` or `void` marker.

## Measurement workflow

1. Capture baseline before editing (`hookah slop --changed --max-score 0`, `hookah slop --json`,
   and `polyscan`).
2. Make the smallest clean change; prefer deleting dead branches over adding wrapper layers.
3. Re-measure after editing and verify exact `before -> after` deltas did not regress (`0 -> 0`)
   with zero prohibited findings in production or test JSON output.
4. Confirm behavior is preserved or strengthened with tests and formal checks.
