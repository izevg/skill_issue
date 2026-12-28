#!/usr/bin/env bash
# Unified fail-fast formal verification runner for skill-issue.
# Runs all three mandatory formal gates:
#   1. Lean 4 (forbidden-token scan, lake build, SkillIssueFormal/Audit.lean axiom inventory)
#   2. Z3 / Z3py (formal/z3/verify.py driven by formal/z3/manifest.json)
#   3. Specular TLA+/TLC (formal/specular/run_tlc.sh)
# Usage: bash .github/scripts/verify-formal.sh
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"

if [[ ! -d formal ]]; then
  echo "error: formal/ directory is missing; all three formal gates are mandatory" >&2
  exit 1
fi

probe_python() {
  local candidate="$1"
  if [[ -x "$candidate" ]] && "$candidate" -c "import sys" >/dev/null 2>&1; then
    return 0
  fi
  return 1
}

find_python() {
  local candidate resolved
  for candidate in /opt/homebrew/bin/python3.13 python3.13 python3; do
    if [[ "$candidate" == /* ]]; then
      resolved="$candidate"
    else
      resolved="$(command -v "$candidate" 2>/dev/null || true)"
    fi
    if [[ -n "$resolved" ]] && probe_python "$resolved"; then
      printf '%s\n' "$resolved"
      return 0
    fi
  done
  if command -v uv >/dev/null 2>&1 && uv --version >/dev/null 2>&1; then
    printf '%s\n' "uv"
    return 0
  fi
  echo "error: working python3 (or uv) is required for formal verification" >&2
  return 1
}

run_python() {
  local py_cmd
  py_cmd="$(find_python)"
  if [[ "$py_cmd" == "uv" ]]; then
    uv run --no-project python "$@"
  else
    "$py_cmd" "$@"
  fi
}

run_lean_gate() {
  local lean_dir="formal/lean"
  if [[ ! -d "$lean_dir" ]]; then
    echo "error: $lean_dir is missing" >&2
    return 1
  fi
  if [[ ! -f "$lean_dir/theorem-inventory.txt" || ! -f "$lean_dir/SkillIssueFormal/Audit.lean" ]]; then
    echo "error: $lean_dir must contain theorem-inventory.txt and SkillIssueFormal/Audit.lean" >&2
    return 1
  fi
  if ! command -v lake >/dev/null 2>&1 && [[ -x "$HOME/.elan/bin/lake" ]]; then
    export PATH="$HOME/.elan/bin:$PATH"
  fi
  if ! command -v lake >/dev/null 2>&1; then
    echo "error: lake not found on PATH or in $HOME/.elan/bin" >&2
    return 1
  fi

  local scan_rc=0
  grep -arnE --include='*.lean' --exclude-dir=.lake \
    '(^|[^[:alnum:]_])(sorry|sorryAx|admit|axiom)([^[:alnum:]_]|$)' "$lean_dir" || scan_rc=$?
  case "$scan_rc" in
    1) ;;
    0)
      echo "error: forbidden Lean token (sorry, sorryAx, admit, or axiom) found" >&2
      return 1
      ;;
    *)
      printf 'error: Lean source scan failed (grep exit %s)\n' "$scan_rc" >&2
      return 1
      ;;
  esac

  (
    cd "$lean_dir"
    lake build
  )

  local audit_file
  audit_file="$(mktemp)"
  trap 'rm -f "$audit_file"' RETURN
  (
    cd "$lean_dir"
    lake env lean SkillIssueFormal/Audit.lean
  ) >"$audit_file"
  cat "$audit_file"

  run_python - "$lean_dir/theorem-inventory.txt" "$audit_file" <<'PYTHON'
import re
import sys
from pathlib import Path

inventory = Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
if not inventory or any(not name or name != name.strip() for name in inventory):
    sys.exit("error: expected one theorem name per inventory line")
expected = set(inventory)
if len(expected) != len(inventory):
    sys.exit("error: duplicate theorem in inventory")

raw_lines = Path(sys.argv[2]).read_text(encoding="utf-8").splitlines()
open_list = re.compile(r"'[^']+' depends on axioms: \[[^\]]*$")
logical_lines = []
in_axiom_list = False
for raw in raw_lines:
    if raw and raw[0].isspace():
        if not in_axiom_list:
            sys.exit(f"error: malformed Lean axiom result (unexpected continuation): {raw!r}")
        logical_lines[-1] = f"{logical_lines[-1].rstrip()} {raw.strip()}"
        if "]" in raw:
            in_axiom_list = False
    else:
        if in_axiom_list:
            sys.exit(f"error: unclosed Lean axiom list before: {raw!r}")
        logical_lines.append(raw)
        if open_list.fullmatch(raw):
            in_axiom_list = True
if in_axiom_list:
    sys.exit("error: unclosed Lean axiom list at end of audit output")

allowed = {"propext", "Classical.choice", "Quot.sound"}
result = re.compile(r"'(.+)' (?:does not depend on any axioms|depends on axioms: \[([^\]]*)\])")
seen = set()
for line in logical_lines:
    match = result.fullmatch(line)
    if not match:
        sys.exit(f"error: malformed Lean axiom result: {line!r}")
    theorem, dependencies = match.groups()
    if theorem not in expected or theorem in seen:
        sys.exit(f"error: unexpected or duplicate Lean axiom result: {theorem}")
    seen.add(theorem)
    if dependencies is not None:
        names = [name.strip() for name in dependencies.split(",")]
        if not set(names) <= allowed or len(names) != len(set(names)):
            sys.exit(f"error: invalid or disallowed axioms for {theorem}: [{dependencies}]")

missing = expected - seen
if missing:
    sys.exit(f"error: missing Lean axiom results: {', '.join(sorted(missing))}")
print(f"lean axiom audit: {len(seen)} theorem(s) verified")
PYTHON
}

run_z3_gate() {
  local z3_dir="formal/z3"
  local verify_py="$z3_dir/verify.py"
  local manifest_json="$z3_dir/manifest.json"
  if [[ ! -f "$verify_py" || ! -f "$manifest_json" ]]; then
    echo "error: $z3_dir must contain verify.py and manifest.json" >&2
    return 1
  fi
  if ! command -v z3 >/dev/null 2>&1 && [[ -x /opt/homebrew/bin/z3 ]]; then
    export PATH="/opt/homebrew/bin:$PATH"
  fi
  if ! command -v z3 >/dev/null 2>&1; then
    echo "error: z3 binary not found on PATH or in /opt/homebrew/bin" >&2
    return 1
  fi
  if ! command -v uv >/dev/null 2>&1; then
    echo "error: uv is required to run $verify_py" >&2
    return 1
  fi

  run_python - "$z3_dir" "$manifest_json" <<'PYTHON'
import json
import sys
from pathlib import Path

z3_root = Path(sys.argv[1])
manifest = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
expected = set(manifest.get("smt_models", {}).keys())
actual = {p.relative_to(z3_root).as_posix() for p in z3_root.rglob("*.smt2")}
missing = sorted(expected - actual)
extra = sorted(actual - expected)
if missing or extra:
    sys.exit(f"error: smt2 inventory mismatch under {z3_root} (missing={missing}, extra={extra})")
PYTHON

  local py_cmd
  py_cmd="$(find_python)"
  local uv_args=(run --with z3-solver)
  if [[ "$py_cmd" != "uv" ]]; then
    uv_args+=(--python "$py_cmd")
  fi
  uv "${uv_args[@]}" python "$verify_py"
}

run_specular_gate() {
  local runner="formal/specular/run_tlc.sh"
  if [[ ! -f "$runner" ]]; then
    echo "error: $runner is missing" >&2
    return 1
  fi
  bash "$runner"
}

echo "==> Formal gate 1/3: Lean 4"
run_lean_gate
echo "==> Formal gate 2/3: Z3 / Z3py"
run_z3_gate
echo "==> Formal gate 3/3: Specular TLA+/TLC"
run_specular_gate
echo "formal verification: ok (Lean 4 + Z3/Z3py + Specular TLC)"
