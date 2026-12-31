#!/usr/bin/env bash
# Pinned polyscan runner for structural health checks.
# Uses a local `polyscan` binary ONLY when it reports exact version POLYSCAN_VERSION;
# otherwise routes through pinned `pnpm dlx` or `npx`.
# Usage: bash .github/scripts/run-polyscan.sh [path...]
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"

readonly POLYSCAN_VERSION="0.9.0"

sources="$(
  git ls-files -- \
    '*.rs' '*.ts' '*.tsx' '*.mts' '*.cts' '*.js' '*.jsx' '*.mjs' '*.cjs' '*.java' '*.go'
)"
if [[ -z "$sources" ]]; then
  echo "polyscan: no supported source files tracked yet; skipping"
  exit 0
fi

targets=("$@")
if [[ "${#targets[@]}" -eq 0 ]]; then
  targets=(.)
fi

if command -v polyscan >/dev/null 2>&1; then
  local_version="$(polyscan --version 2>/dev/null || polyscan version 2>/dev/null || true)"
  parsed_version="${local_version#polyscan }"
  parsed_version="${parsed_version#version }"
  if [[ "$parsed_version" == "$POLYSCAN_VERSION" ]]; then
    polyscan check --max-complexity 10 --max-cycles 0 "${targets[@]}"
    exit $?
  fi
  printf 'polyscan: ambient polyscan (%s) does not match pinned %s; using package runner\n' \
    "${local_version:-unknown}" "$POLYSCAN_VERSION" >&2
fi

if command -v pnpm >/dev/null 2>&1; then
  pnpm dlx "polyscan@${POLYSCAN_VERSION}" check --max-complexity 10 --max-cycles 0 "${targets[@]}"
elif command -v npx >/dev/null 2>&1; then
  npx --yes "polyscan@${POLYSCAN_VERSION}" check --max-complexity 10 --max-cycles 0 "${targets[@]}"
else
  echo "error: polyscan@${POLYSCAN_VERSION}, pnpm, or npx is required" >&2
  exit 1
fi
