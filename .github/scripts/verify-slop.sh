#!/usr/bin/env bash
# Enforces Sloppiness Index = 0, audits hookah slop JSON across production and test files,
# validates tracked Python files (including .github/) and shell scripts, and fails closed on
# supplemental Rust/TS/JS test-source hygiene violations.
# Usage: bash .github/scripts/verify-slop.sh
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"

if ! command -v hookah >/dev/null 2>&1; then
  echo "error: hookah is not installed on PATH" >&2
  exit 1
fi

if hookah slop --help 2>&1 | grep -q -- '--max-score'; then
  hookah slop --max-score 0
fi

report="$(mktemp)"
trap 'rm -f "$report"' EXIT
hookah slop --json >"$report"

python3 - "$report" <<'PYTHON'
import json
import sys
from pathlib import Path

data = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
partial = data.get("partial")
findings = data.get("findings", [])
files = data.get("files", [])

errors = []
if partial is not False:
    errors.append(f"expected partial false, got {partial!r}")
if not isinstance(findings, list) or findings:
    errors.append(f"expected 0 findings in JSON output, got {len(findings)}: {findings[:5]}")

if data.get("v") == 2:
    summary = data.get("summary", {})
    total_findings = summary.get("total_findings", data.get("total_findings"))
    if total_findings != 0:
        errors.append(f"expected total_findings 0, got {total_findings!r}")
else:
    index = data.get("index")
    dimensions = data.get("dimensions", [])
    if index != 0:
        errors.append(f"expected index 0, got {index!r}")
    degraded = [d.get("dimension") for d in dimensions if d.get("degraded")]
    if degraded:
        errors.append(f"degraded dimensions reported: {', '.join(str(x) for x in degraded)}")

if errors:
    for msg in errors:
        print(f"error: hookah slop JSON audit: {msg}", file=sys.stderr)
    sys.exit(1)

print(f"hookah slop JSON audit: ok (index=0, files={len(files)}, findings=0, partial=false)")
PYTHON

# Explicit Python audit covers .github/**/*.py and any other tracked Python sources.
python3 .github/scripts/verify-python-hygiene.py

# Explicit shell audit covers all tracked .sh scripts (including .github/scripts/*.sh).
shell_files=()
while IFS= read -r path; do
  [[ -n "$path" ]] && shell_files+=("$path")
done < <(git ls-files '*.sh')
if [[ "${#shell_files[@]}" -eq 0 ]]; then
  echo "error: expected at least one tracked shell script to audit" >&2
  exit 1
fi
if ! command -v shellcheck >/dev/null 2>&1; then
  echo "error: shellcheck is required to audit shell scripts" >&2
  exit 1
fi
shellcheck "${shell_files[@]}"
for sh_file in "${shell_files[@]}"; do
  bash -n "$sh_file"
done
printf 'shell-hygiene: ok (%d shell script(s) evaluated)\n' "${#shell_files[@]}"

# Supplemental Rust/TS/JS hygiene checks fail on violations or scan errors.
violations=0

check_pattern() {
  local label="$1"
  local pattern="$2"
  shift 2
  local matches rc=0
  matches="$(git grep -nE "$pattern" -- "$@")" || rc=$?
  if [[ "$rc" -gt 1 ]]; then
    printf 'error: git grep failed (%s, exit %s)\n' "$label" "$rc" >&2
    exit 1
  fi
  if [[ "$rc" -eq 0 ]]; then
    printf 'error: supplemental hygiene violation [%s]:\n%s\n' "$label" "$matches" >&2
    violations=1
  fi
}

filter_unjustified() {
  local label="$1"
  local pattern="$2"
  shift 2
  local matches rc=0
  matches="$(git grep -nE "$pattern" -- "$@")" || rc=$?
  if [[ "$rc" -gt 1 ]]; then
    printf 'error: git grep failed (%s, exit %s)\n' "$label" "$rc" >&2
    exit 1
  fi
  if [[ "$rc" -eq 0 ]]; then
    local filtered=""
    filtered="$(printf '%s\n' "$matches" | grep -vE 'invariant:|// safety:|// test-panic:' || true)"
    if [[ -n "$filtered" ]]; then
      printf 'error: supplemental hygiene violation [%s]:\n%s\n' "$label" "$filtered" >&2
      violations=1
    fi
  fi
}

rust_count="$(git ls-files '*.rs' | wc -l | tr -d ' ')"
ts_count="$(git ls-files '*.ts' '*.tsx' '*.mts' '*.cts' '*.js' '*.jsx' '*.mjs' '*.cjs' | wc -l | tr -d ' ')"

if [[ "$rust_count" -gt 0 ]]; then
  python3 .github/scripts/verify-rust-attributes.py || violations=1
  filter_unjustified "rust-unjustified-panic" \
    '\.(unwrap|expect)[[:space:]]*\(|panic![[:space:]]*\(' \
    '*.rs'
  filter_unjustified "rust-swallowed-error" \
    'let[[:space:]]+_[[:space:]]*=|\.ok[[:space:]]*\(|Result::ok|Err[[:space:]]*\([^)]*\)[[:space:]]*=>[[:space:]]*\{[[:space:]]*\}' \
    '*.rs'
fi

if [[ "$ts_count" -gt 0 ]]; then
  check_pattern "ts-escape-hatch" \
    'as[[:space:]]+(any|unknown)|@ts-(ignore|expect-error|nocheck)' \
    '*.ts' '*.tsx' '*.mts' '*.cts' '*.js' '*.jsx' '*.mjs' '*.cjs'
  filter_unjustified "ts-swallowed-error" \
    'catch[[:space:]]*(\([^)]*\))?[[:space:]]*\{[[:space:]]*\}|(^|[^[:alnum:]_])void[[:space:]]+' \
    '*.ts' '*.tsx' '*.mts' '*.cts' '*.js' '*.jsx' '*.mjs' '*.cjs'
fi

printf 'supplemental-hygiene: evaluated %s Rust and %s TS/JS file(s)\n' "$rust_count" "$ts_count"
if [[ "$violations" -ne 0 ]]; then
  echo "verify-slop: failed with supplemental hygiene violations" >&2
  exit 1
fi
echo "verify-slop: ok"
