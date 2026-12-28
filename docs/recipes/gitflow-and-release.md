# Gitflow and Release Recipe

`skill-issue` uses a linear Gitflow workflow with automated semantic versioning via `git-cliff`,
multi-platform static Rust binaries, checksums, and build attestations.

## Branch model

```text
feature/*  ──(squash PR)──►  release/X.Y.Z  ──(rebase PR)──►  main  ──►  vX.Y.Z tag & release
hotfix/*   ──(squash PR)───────────────────────────────────►  main
```

1. **Feature branches (`feature/*`)** branch off the active `release/X.Y.Z` integration branch.
2. Open a PR into `release/X.Y.Z`. **Squash merge only.** The PR title becomes the single squashed
   commit on `release/X.Y.Z` and must satisfy Conventional Commits: `type(scope)!: description`.
3. When a release is ready, open a PR from `release/X.Y.Z` into `main`. **Rebase merge only**
   (never squash, never merge commit). Rebase keeps history linear and preserves every squashed
   Conventional Commit on `main` so `git-cliff` computes the exact next version.
4. Urgent hotfixes may target `main` directly via a squash-merged PR.

## Git identity and commit hygiene

Configure repository identity before committing:

```sh
git config user.email "1331439+izevg@users.noreply.github.com"
# SSH signing / push key: id_rsa__personal
```

Commit rules:

- **Conventional Commits only:** `feat`, `fix`, `perf`, `docs`, `chore`, `ci`, `test`, `refactor`,
  `style`, `build`.
- **Zero agent attribution:** no `Co-Authored-By:` lines for agents, no "Generated with ..."
  footers, no agent names or tool links.
- **One logical change per commit.**
- **Never use `--no-verify`.** Never force-push shared branches.
- **Shared stash rule:** Git worktrees share one stash stack. Set work aside on a temporary WIP
  commit rather than running bare `git stash pop`, `drop`, or `clear`.

## Versioning rules (`git-cliff`)

`Cargo.toml` stays permanently at `0.0.0`. The git tag is the single source of truth for the
release version and is injected at build time. No release commit is pushed back to `main`.

The first release tag is **`v0.1.0`**. After that, `git-cliff` inspects Conventional Commits since
the previous `vX.Y.Z` tag:

| Commit type | Bump at `< 1.0.0` | Bump at `>= 1.0.0` |
| --- | --- | --- |
| `feat` | minor | minor |
| `fix`, `perf` | patch | patch |
| `!` or `BREAKING CHANGE:` | minor | major |
| `docs`, `chore`, `ci`, `test`, `refactor`, `style`, `build` | none | none |

Release notes are generated automatically from Conventional Commits; no hand-edited changelog is
committed.

## Multi-platform release artifacts and supply chain

Release workflows under `.github/workflows/` build static `skill-issue` binaries for:

- Linux (`x86_64`, `aarch64`)
- macOS (`aarch64`, `x86_64`)
- Windows (`x86_64`, `aarch64`)

Each release publishes:

1. Platform archive files (`.tar.gz` / `.zip`).
2. `SHA256SUMS` covering every published archive.
3. GitHub artifact attestations verifiable with `gh attestation verify`.

Users should always have verifiable installation paths — never rely solely on `curl | sh` (links
below apply once `v0.1.0` is tagged on [Releases](https://github.com/izevg/skill_issue/releases)):

```sh
# Locked build from source (once v0.1.0 is tagged)
cargo install --git https://github.com/izevg/skill_issue --tag v0.1.0 --locked --bin skill-issue skill-issue-cli
```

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

```sh
gh attestation verify 'skill-issue-<platform>.<extension>' --repo izevg/skill_issue
```

Release jobs should also publish per-archive `<archive>.sha256` checksum files alongside the
combined `SHA256SUMS` manifest.

## Self-update release contract (`v0.1.0+`)

Published release archives follow the exact 6-target naming scheme consumed by `skill-issue update`
(and detached `skill-issue update --background` on `SessionStart`):

- `skill-issue-<ver>-x86_64-unknown-linux-musl.tar.gz`
- `skill-issue-<ver>-aarch64-unknown-linux-musl.tar.gz`
- `skill-issue-<ver>-x86_64-apple-darwin.tar.gz`
- `skill-issue-<ver>-aarch64-apple-darwin.tar.gz`
- `skill-issue-<ver>-x86_64-pc-windows-msvc.zip`
- `skill-issue-<ver>-aarch64-pc-windows-msvc.zip`

Each release must include a matching `SHA256SUMS` manifest and embed the tag version into the binary
so `--version` matches before replacement (atomic same-filesystem rename on Unix Linux/macOS;
two-step rollback-capable `skill-issue.exe` -> `skill-issue.exe.old` rename sequence on Windows,
restoring `.old` on failure and cleaning it up on a later run). Self-update uses hardcoded
`izevg/skill_issue` HTTPS URLs (system cert store, 5s connect / 60s request timeout, debug-only
override compiled out of release binaries), extracts only the executable in memory, uses
`~/.cache/skill-issue/update/state.json` + `update.lock` (24h throttle, 1h on failure, one-time
announcement on the next session start), refuses `0.0.0` dev builds and package-manager paths
(`~/.cargo/bin`, Homebrew, mise, Nix), and supports global-only opt-out via
`SKILL_ISSUE_NO_UPDATE=1` or `[update] check = false` in `~/.config/skill-issue/config.toml`
(`%APPDATA%\skill-issue\config.toml`; `[update] auto = false` keeps checks active and notifies
without installing). Full contract:
[`../specs/interfaces/mcp-and-cli.md#self-update-contract-v010`](../specs/interfaces/mcp-and-cli.md#self-update-contract-v010).

## Manual, dry-run, and emergency releases

- **Dry run:** trigger the release workflow manually without publishing artifacts to verify
  cross-compilation, packaging, and checksums.
- **Emergency tag:** tag the exact verified commit and push the tag:
  ```sh
  git tag vX.Y.Z <commit-sha>
  git push origin vX.Y.Z
  ```
- **Skip a release:** keep non-user-facing changes under `docs:`, `chore:`, `ci:`, `test:`,
  `refactor:`, `style:`, or `build:`.

## Pre-release checklist

1. `bash .github/scripts/rule-of-four.sh` exits `0`.
2. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and
   `cargo test --workspace` pass on Linux, macOS, and Windows.
3. `bash .github/scripts/verify-slop.sh` passes (`hookah slop --max-score 0`, `hookah slop --json`
   findings audit, Python/shell hygiene checks, and the
   [supplemental test-source hygiene check](anti-slop.md#supplemental-test-source-hygiene-check)),
   and `bash .github/scripts/run-polyscan.sh` (`polyscan@0.9.0`) reports zero issues.
4. `bash .github/scripts/verify-formal.sh` passes all three formal gates: Lean 4 (`0` `sorry`,
   `0` custom axioms via `SkillIssueFormal/Audit.lean`), Z3/Z3py (`verify.py` + `formal/z3/smt/*.smt2`),
   and Specular TLA+/TLC (`formal/specular/run_tlc.sh`).
5. The [full release and release-candidate sweep](testing-and-mutants.md#full-release-and-release-candidate-sweep)
   runs `cargo-mutants` across the workspace without `--iterate` or `--in-diff` and reports zero
   unexplained survivors in critical code.
6. Mandatory **`gpt-6.3-astra` (`high`)** acceptance audit has passed on merged `release/0.1.0`
   before pushing or releasing to `main`.
7. README and docs match actual implemented capabilities and published benchmark status (no
   unmeasured claims).
