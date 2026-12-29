#!/usr/bin/env bash
set -euo pipefail

# Runs the Rust workspace test suite inside an isolated temporary directory,
# measures T5 lifecycle phases (setup, run, reset, teardown), validates every
# expected non-empty test target, enforces zero leaked temp resources, and
# ALWAYS emits a machine-readable JSON summary (even on failure).

summary_path="${SKILL_ISSUE_TEST_SUMMARY_PATH:-}"
setup_start_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"

tmp_root=""
log_file=""
setup_ms=0
run_ms=0
reset_ms=0
teardown_ms=0
test_status=1
leaked_count=0
leaked_entries=()
summary_emitted=0

emit_summary() {
  local final_exit="$1"
  local td_start_ns td_end_ns summary_json
  td_start_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"

  if [[ -n "$tmp_root" && -d "$tmp_root" ]]; then
    leaked_entries=()
    while IFS= read -r entry; do
      [[ -n "$entry" ]] && leaked_entries+=("$entry")
    done < <(find "$tmp_root" -mindepth 1 -maxdepth 3 | sort)
    leaked_count="${#leaked_entries[@]}"
  fi

  local reset_start_ns reset_end_ns
  reset_start_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"
  if [[ -n "$tmp_root" && -d "$tmp_root" ]]; then
    rm -rf "$tmp_root"
  fi
  reset_end_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"
  reset_ms="$(( (reset_end_ns - reset_start_ns) / 1000000 ))"

  td_end_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"
  teardown_ms="$(( (td_end_ns - td_start_ns) / 1000000 ))"

  local parse_rc=0
  set +e
  summary_json="$(
    python3 - "$log_file" "$setup_ms" "$run_ms" "$reset_ms" "$teardown_ms" \
      "$leaked_count" "$test_status" "$final_exit" <<'PY'
import json, math, os, re, sys

(
    log_path,
    setup_ms,
    run_ms,
    reset_ms,
    teardown_ms,
    leaked_count,
    test_status,
    final_exit,
) = (
    sys.argv[1],
    int(sys.argv[2]),
    int(sys.argv[3]),
    int(sys.argv[4]),
    int(sys.argv[5]),
    int(sys.argv[6]),
    int(sys.argv[7]),
    int(sys.argv[8]),
)

EXPECTED_NONEMPTY_TARGETS = [
    "skill-issue-adapters::unittests src/lib.rs",
    "skill-issue-adapters::tests/composition/main.rs",
    "skill-issue-adapters::tests/config_fs.rs",
    "skill-issue-adapters::tests/storage.rs",
    "skill-issue-adapters::tests/systemone.rs",
    "skill-issue-adapters::tests/updater.rs",
    "skill-issue-application::unittests src/lib.rs",
    "skill-issue-application::tests/admin_update/main.rs",
    "skill-issue-application::tests/library/main.rs",
    "skill-issue-application::tests/pull/main.rs",
    "skill-issue-application::tests/push/main.rs",
    "skill-issue-domain::tests/activation/main.rs",
    "skill-issue-domain::tests/breaker/main.rs",
    "skill-issue-domain::tests/governor/main.rs",
    "skill-issue-domain::tests/retrieval/main.rs",
    "skill-issue-domain::tests/safety/main.rs",
    "skill-issue-domain::tests/session/main.rs",
    "skill-issue-domain::tests/update/main.rs",
    "skill-issue-harness::tests/hooks.rs",
    "skill-issue-harness::tests/mcp.rs",
    "skill-issue-harness::tests/paths.rs",
    "skill-issue-harness::tests/plugins.rs",
]

INTENTIONAL_EMPTY_HARNESSES = {
    "skill-issue-domain::unittests src/lib.rs",
    "skill-issue-harness::unittests src/lib.rs",
    "Doc-tests skill_issue_adapters",
    "Doc-tests skill_issue_application",
    "Doc-tests skill_issue_domain",
    "Doc-tests skill_issue_harness",
}

running_re = re.compile(r"^\s*Running\s+(.+?)\s+\(([^)]+)\)")
doctest_re = re.compile(r"^\s*(Doc-tests\s+\S+)\s*$")
result_re = re.compile(
    r"test result:\s+(ok|FAILED)\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;\s+"
    r"(\d+)\s+ignored;\s+(\d+)\s+measured;\s+(\d+)\s+filtered out;\s+finished in\s+([0-9.]+)s"
)

def crate_from_binary(bin_path):
    for crate in (
        "skill-issue-adapters",
        "skill-issue-application",
        "skill-issue-domain",
        "skill-issue-harness",
    ):
        if crate in bin_path or crate.replace("-", "_") in bin_path:
            return crate
    return "workspace"

targets = []
current_target = None

if log_path and os.path.exists(log_path):
    with open(log_path, "r", encoding="utf-8", errors="replace") as fh:
        for raw_line in fh:
            line = raw_line.rstrip("\r\n")
            m_run = running_re.match(line)
            if m_run:
                crate = crate_from_binary(m_run.group(2))
                current_target = f"{crate}::{m_run.group(1)}"
                continue
            m_doc = doctest_re.match(line)
            if m_doc:
                current_target = m_doc.group(1)
                continue
            m_res = result_re.search(line)
            if m_res:
                targets.append(
                    {
                        "target": current_target or "unknown",
                        "status": m_res.group(1),
                        "passed": int(m_res.group(2)),
                        "failed": int(m_res.group(3)),
                        "ignored": int(m_res.group(4)),
                        "filteredOut": int(m_res.group(6)),
                        "durationMs": round(float(m_res.group(7)) * 1000.0, 2),
                    }
                )
                current_target = None

passed = sum(t["passed"] for t in targets)
failed = sum(t["failed"] for t in targets)
ignored = sum(t["ignored"] for t in targets)
filtered = sum(t["filteredOut"] for t in targets)
total_executed = passed + failed

nonempty_by_name = {}
for entry in targets:
    name = entry["target"]
    executed = entry["passed"] + entry["failed"]
    nonempty_by_name[name] = nonempty_by_name.get(name, 0) + executed

missing_or_empty_targets = [
    name for name in EXPECTED_NONEMPTY_TARGETS if nonempty_by_name.get(name, 0) == 0
]
unexpected_empty_targets = [
    t["target"]
    for t in targets
    if (t["passed"] + t["failed"]) == 0
    and t["target"] not in INTENTIONAL_EMPTY_HARNESSES
]

durations = sorted(t["durationMs"] for t in targets if (t["passed"] + t["failed"]) > 0)

def percentile(values, pct):
    if not values:
        return 0.0
    idx = max(0, min(len(values) - 1, math.ceil((pct / 100.0) * len(values)) - 1))
    return values[idx]

slow_targets = sorted(
    [
        {"target": t["target"], "durationMs": t["durationMs"], "tests": t["passed"] + t["failed"]}
        for t in targets
        if (t["passed"] + t["failed"]) > 0
    ],
    key=lambda x: x["durationMs"],
    reverse=True,
)[:5]

t5_violations = []
if test_status == 0 and total_executed == 0:
    t5_violations.append("zero_tests_executed")
if test_status == 0 and filtered > 0:
    t5_violations.append(f"filtered_out_tests:{filtered}")
if test_status == 0 and missing_or_empty_targets:
    t5_violations.append(
        "missing_or_empty_expected_targets:" + ",".join(missing_or_empty_targets)
    )
if test_status == 0 and unexpected_empty_targets:
    t5_violations.append(
        "unexpected_empty_targets:" + ",".join(unexpected_empty_targets)
    )
if leaked_count != 0:
    t5_violations.append(f"leaked_temp_resources:{leaked_count}")

summary = {
    "schemaVersion": 2,
    "suiteCount": len(targets),
    "testCount": total_executed,
    "passed": passed,
    "failed": failed,
    "ignored": ignored,
    "filteredOut": filtered,
    "retryCount": 0,
    "flakeCount": 0,
    "leakedResourceCount": leaked_count,
    "phaseDurationsMs": {
        "setup": setup_ms,
        "run": run_ms,
        "reset": reset_ms,
        "teardown": teardown_ms,
        "total": setup_ms + run_ms + reset_ms + teardown_ms,
    },
    "targetLatencyMs": {
        "p50": percentile(durations, 50),
        "p95": percentile(durations, 95),
        "max": durations[-1] if durations else 0.0,
    },
    "slowTargets": slow_targets,
    "intentionalEmptyHarnesses": sorted(INTENTIONAL_EMPTY_HARNESSES),
    "missingOrEmptyExpectedTargets": missing_or_empty_targets,
    "unexpectedEmptyTargets": unexpected_empty_targets,
    "t5Violations": t5_violations,
    "cargoExitCode": test_status,
    "exitCode": 1 if (final_exit == 0 and t5_violations) else final_exit,
}
print(json.dumps(summary, sort_keys=True))
if final_exit == 0 and t5_violations:
    sys.stderr.write("ERROR: T5 violations: " + ", ".join(t5_violations) + "\n")
    sys.exit(2)
PY
  )"
  parse_rc=$?
  set -e

  if [[ -n "$log_file" && -f "$log_file" ]]; then
    rm -f "$log_file"
  fi

  if [[ -n "$summary_path" ]]; then
    printf '%s\n' "$summary_json" >"$summary_path"
  fi
  printf 'T5_TEST_SUMMARY %s\n' "$summary_json"
  summary_emitted=1
  return "$parse_rc"
}

on_exit() {
  local rc=$?
  if [[ "$summary_emitted" -eq 0 ]]; then
    emit_summary "$rc" || true
  fi
}
trap on_exit EXIT

tmp_root="$(mktemp -d)"
log_file="$(mktemp)"
setup_end_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"
setup_ms="$(( (setup_end_ns - setup_start_ns) / 1000000 ))"

run_start_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"
set +e
TMPDIR="$tmp_root" TEMP="$tmp_root" TMP="$tmp_root" \
  cargo test --workspace --no-fail-fast "$@" 2>&1 | tee "$log_file"
test_status="${PIPESTATUS[0]}"
set -e
run_end_ns="$(python3 -c 'import time; print(time.monotonic_ns())')"
run_ms="$(( (run_end_ns - run_start_ns) / 1000000 ))"

final_rc="$test_status"
if [[ -n "$tmp_root" && -d "$tmp_root" ]]; then
  while IFS= read -r entry; do
    [[ -n "$entry" ]] && leaked_entries+=("$entry")
  done < <(find "$tmp_root" -mindepth 1 -maxdepth 3 | sort)
  leaked_count="${#leaked_entries[@]}"
fi

if [[ "$final_rc" -eq 0 && "$leaked_count" -ne 0 ]]; then
  echo "ERROR: T5 violation: $leaked_count leaked resource(s) remained in isolated TMPDIR:" >&2
  printf '  %s\n' "${leaked_entries[@]}" >&2
  final_rc=1
fi

set +e
emit_summary "$final_rc"
t5_rc=$?
set -e

if [[ "$final_rc" -ne 0 ]]; then
  exit "$final_rc"
fi
if [[ "$t5_rc" -ne 0 ]]; then
  exit 1
fi
