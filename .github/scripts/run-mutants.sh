#!/usr/bin/env bash
# Incremental cargo-mutants runner cached under ~/.cache/skill-issue/mutants.
# Cache reuse (`--iterate`) requires a clean checkout AND a caller-supplied 64-hex MUTANTS_ENV_KEY
# pinning external mutation inputs; otherwise it falls back to a fresh output directory.
# Usage:
#   bash .github/scripts/run-mutants.sh                 # PR diff-scoped run
#   bash .github/scripts/run-mutants.sh --release-sweep # Clean full sweep (no --iterate)
#   bash .github/scripts/run-mutants.sh --cache-path    # Print the pinned PR output directory
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"

mode="${1:-}"
if [[ "$#" -gt 1 ]]; then
  echo "error: expected at most one argument" >&2
  exit 2
fi
case "$mode" in
  ''|--release-sweep|--cache-path) ;;
  *) printf 'error: unknown argument: %s\n' "$mode" >&2; exit 2 ;;
esac

if [[ ! -f Cargo.toml ]]; then
  echo "error: Cargo.toml not found; workspace crates have not landed yet" >&2
  exit 1
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo is not installed (run mise install)" >&2
  exit 1
fi

if [[ "$mode" != --cache-path ]]; then
  rustc_version="$(rustc --version)"
  cargo_version="$(cargo --version)"
  mutants_version="$(cargo mutants --version)"
  printf 'mutants: toolchain (%s | %s | %s)\n' "$rustc_version" "$cargo_version" "$mutants_version"
fi

cache_root="${MUTANTS_CACHE_ROOT:-$HOME/.cache/skill-issue/mutants}"

jobs_args=()
if [[ -n "${MUTANTS_JOBS:-}" ]]; then
  jobs_args=(-j "$MUTANTS_JOBS")
fi

if [[ "$mode" == --release-sweep ]]; then
  mkdir -p "$cache_root"
  output="$(mktemp -d "$cache_root/release.XXXXXXXX")"
  printf 'mutants: running full release sweep -> %s\n' "$output"
  cargo mutants --workspace --baseline run ${jobs_args[@]+"${jobs_args[@]}"} --output "$output"
  exit 0
fi

revision="$(git rev-parse HEAD)"

if [[ -n "${MUTANTS_BASE:-}" ]]; then
  base="$(git merge-base "$MUTANTS_BASE" "$revision")"
elif git rev-parse --verify --quiet origin/release/0.1.0 >/dev/null; then
  base="$(git merge-base origin/release/0.1.0 "$revision")"
elif git rev-parse --verify --quiet origin/main >/dev/null; then
  base="$(git merge-base origin/main "$revision")"
elif git rev-parse --verify --quiet "${revision}^" >/dev/null; then
  base="$(git rev-parse --verify --quiet "${revision}^")"
else
  base="$revision"
fi

use_iterate=false
if [[ -n "${MUTANTS_ENV_KEY:-}" ]]; then
  if [[ "${#MUTANTS_ENV_KEY}" -ne 64 ]] ||
      ! printf '%s\n' "$MUTANTS_ENV_KEY" | LC_ALL=C grep -qxE '[0-9a-f]{64}'; then
    echo "error: MUTANTS_ENV_KEY must be a 64-character lowercase SHA-256 hex digest" >&2
    exit 1
  fi
  dirty="$(git status --porcelain --untracked-files=all --ignore-submodules=none)"
  if [[ -n "$dirty" ]]; then
    echo "error: use a clean checkout when reusing cached mutation results with MUTANTS_ENV_KEY" >&2
    exit 1
  fi
  use_iterate=true
  output="$cache_root/$revision/$base/$MUTANTS_ENV_KEY"
  if [[ "$mode" == --cache-path ]]; then
    printf '%s\n' "$output"
    exit 0
  fi
  mkdir -p "$output"
else
  if [[ "$mode" == --cache-path ]]; then
    echo "error: --cache-path requires MUTANTS_ENV_KEY" >&2
    exit 1
  fi
  mkdir -p "$cache_root"
  output="$(mktemp -d "$cache_root/pr-unpinned.XXXXXXXX")"
  echo "mutants: MUTANTS_ENV_KEY not set; using fresh output without --iterate"
fi

patch="$(mktemp)"
trap 'rm -f "$patch"' EXIT
git diff --no-ext-diff --no-textconv --src-prefix=a/ --dst-prefix=b/ "$base" "$revision" -- >"$patch"

printf 'mutants: PR diff run (base=%s, iterate=%s) -> %s\n' "$base" "$use_iterate" "$output"
if [[ "$use_iterate" == true ]]; then
  cargo mutants --workspace --baseline run ${jobs_args[@]+"${jobs_args[@]}"} \
    --iterate --output "$output" --in-diff "$patch"
else
  cargo mutants --workspace --baseline run ${jobs_args[@]+"${jobs_args[@]}"} \
    --output "$output" --in-diff "$patch"
fi
