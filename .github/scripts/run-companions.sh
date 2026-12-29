#!/usr/bin/env bash
# Run the shared producer contract, companion, and real Chromium tests.
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"
suite="$repo_root/crates/harness/tests/companions"
orca_plugin="$repo_root/crates/harness/src/plugins/orca"

pnpm --dir "$suite" install --frozen-lockfile

if [[ -z "${COMPANION_BINARY:-}" ]]; then
  cargo build --locked --release -p skill-issue-cli
  target_dir="$(cargo metadata --no-deps --format-version 1 | node -p 'JSON.parse(require("node:fs").readFileSync(0, "utf8")).target_directory')"
  export COMPANION_BINARY="$target_dir/release/skill-issue"
fi

if [[ "${COMPANION_INSTALL_CHROMIUM:-0}" == "1" ]]; then
  pnpm --dir "$suite" exec playwright-core install --with-deps chromium
fi

pnpm --dir "$suite" test
pnpm --dir "$suite" test:e2e

if command -v orca >/dev/null 2>&1; then
  orca plugin validate "$orca_plugin/plugin"
  orca plugin check "$orca_plugin/plugin"
  orca plugin test "$orca_plugin"
else
  printf '%s\n' 'Orca CLI unavailable. The panel executed in Vitest.'
fi
