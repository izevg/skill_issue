#!/usr/bin/env bash
set -euo pipefail

# Runs the full Rust workspace test suite inside an isolated temporary directory,
# enforces T5 zero-leak and non-empty suite execution, and emits a machine-readable
# lifecycle summary.

tmp_root="$(mktemp -d)"
log_file="$(mktemp)"
summary_path="${SKILL_ISSUE_TEST_SUMMARY_PATH:-}"

cleanup() {
  rm -rf "$tmp_root" "$log_file"
}
trap cleanup EXIT

start_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"

set +e
TMPDIR="$tmp_root" TEMP="$tmp_root" TMP="$tmp_root" \
  cargo test --workspace --no-fail-fast "$@" 2>&1 | tee "$log_file"
test_status="${PIPESTATUS[0]}"
set -e

end_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"
duration_ms="$(( (end_ns - start_ns) / 1000000 ))"

leaked_entries=()
while IFS= read -r entry; do
  [[ -n "$entry" ]] && leaked_entries+=("$entry")
done < <(find "$tmp_root" -mindepth 1 -maxdepth 2 | sort)

leaked_count="${#leaked_entries[@]}"

summary_json="$(
  python3 - "$log_file" "$duration_ms" "$leaked_count" "$test_status" <<'PY'
import json, re, sys

log_path, duration_ms, leaked_count, test_status = (
    sys.argv[1],
    int(sys.argv[2]),
    int(sys.argv[3]),
    int(sys.argv[4]),
)

passed = 0
failed = 0
ignored = 0
filtered = 0
suites = 0

pattern = re.compile(
    r"test result:\s+(ok|FAILED)\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;\s+(\d+)\s+ignored;\s+(\d+)\s+measured;\s+(\d+)\s+filtered out"
)

with open(log_path, "r", encoding="utf-8", errors="replace") as fh:
    for line in fh:
        match = pattern.search(line)
        if match:
            suites += 1
            passed += int(match.group(2))
            failed += int(match.group(3))
            ignored += int(match.group(4))
            filtered += int(match.group(6))

total_executed = passed + failed
summary = {
    "schemaVersion": 1,
    "suiteCount": suites,
    "testCount": total_executed,
    "passed": passed,
    "failed": failed,
    "ignored": ignored,
    "filteredOut": filtered,
    "retryCount": 0,
    "flakeCount": 0,
    "leakedResourceCount": leaked_count,
    "durationMs": duration_ms,
    "exitCode": test_status,
}
print(json.dumps(summary, sort_keys=True))
if test_status == 0 and total_executed == 0:
    sys.exit(2)
PY
)"
parse_status=$?

if [[ -n "$summary_path" ]]; then
  printf '%s\n' "$summary_json" >"$summary_path"
fi

printf 'T5_TEST_SUMMARY %s\n' "$summary_json"

if [[ "$test_status" -ne 0 ]]; then
  exit "$test_status"
fi

if [[ "$parse_status" -ne 0 ]]; then
  echo "ERROR: T5 violation: zero Rust tests were executed." >&2
  exit 1
fi

if [[ "$leaked_count" -ne 0 ]]; then
  echo "ERROR: T5 violation: $leaked_count leaked resource(s) remained in isolated TMPDIR:" >&2
  printf '  %s\n' "${leaked_entries[@]}" >&2
  exit 1
fi
