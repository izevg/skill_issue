#!/usr/bin/env bash
set -euo pipefail

# Stable libtest does not expose case timings. Run each discovered case in its
# own process and temporary directory, with the crate as its working directory.
exec python3 - "$@" <<'PY'
import collections
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

EXPECTED_NONEMPTY_TARGETS = [
    "skill-issue-adapters::unittests src/lib.rs",
    "skill-issue-adapters::tests/composition/main.rs",
    "skill-issue-adapters::tests/config_fs.rs",
    "skill-issue-adapters::tests/storage.rs",
    "skill-issue-adapters::tests/systemone.rs",
    *(["skill-issue-adapters::tests/updater.rs"] if os.name == "posix" else []),
    "skill-issue-cli::tests/e2e/main.rs",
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
    "skill-issue-harness::tests/companions/main.rs",
    "skill-issue-harness::tests/hooks.rs",
    "skill-issue-harness::tests/mcp.rs",
    "skill-issue-harness::tests/paths.rs",
    "skill-issue-harness::tests/plugins.rs",
    "skill-issue-setup::unittests src/lib.rs",
    "skill-issue-setup::tests/filesystem.rs",
]

INTENTIONAL_EMPTY_HARNESSES = {
    "skill-issue-domain::unittests src/lib.rs",
    "skill-issue-harness::unittests src/lib.rs",
    *([] if os.name == "posix" else ["skill-issue-adapters::tests/updater.rs"]),
    "Doc-tests skill_issue_adapters",
    "Doc-tests skill_issue_application",
    "Doc-tests skill_issue_domain",
    "Doc-tests skill_issue_harness",
    "Doc-tests skill_issue_setup",
}


def now():
    return time.monotonic_ns()


def ms(ns):
    return round(ns / 1_000_000, 3)


def arguments(args):
    boundary = args.index("--") if "--" in args else len(args)
    cargo = args[:boundary]
    harness = args[boundary + 1 :]
    # Cargo accepts a single positional TESTNAME before the separator.
    if cargo and not cargo[-1].startswith("-") and (len(cargo) == 1 or cargo[-2] == "--locked"):
        harness.insert(0, cargo.pop())
    return cargo, harness


def process_status(code):
    return code if code >= 0 else 128 - code


def artifacts(options):
    command = [
        "cargo",
        "test",
        "--workspace",
        "--no-run",
        "--message-format=json-render-diagnostics",
        *options,
    ]
    output = subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True)
    targets = {}
    for line in output.stdout.splitlines():
        item = json.loads(line)
        if not item.get("executable") or not item["profile"]["test"]:
            continue
        root = Path(item["manifest_path"]).parent
        source = Path(item["target"]["src_path"]).relative_to(root).as_posix()
        unit = "lib" in item["target"]["kind"]
        label = ("unittests " if unit else "") + source
        name = f"skill-issue-{root.name}::{label}"
        targets[name] = (root, item["executable"])
    return targets


def discover(root, binary, filters):
    output = subprocess.run(
        [binary, *filters, "--list", "--format", "terse"],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    )
    return [line[:-6] for line in output.stdout.splitlines() if line.endswith(": test")]


def check_workers():
    if not process_groups or os.name != "posix":
        return
    listing = subprocess.run(
        ["ps", "-A", "-o", "pgid=,pid="], check=True, capture_output=True, text=True
    )
    for line in listing.stdout.splitlines():
        group, pid = map(int, line.split())
        if group in process_groups and group != pid:
            residual.append(f"process:{pid} in test group {group}")


def reset_fixture(directory, target):
    began = now()
    residual.extend(str(entry) for entry in directory.iterdir())
    shutil.rmtree(directory)
    resets[target] += now() - began


def measure(child):
    # Libtest flushes its run header before dispatching the case. Exclude process
    # startup, dynamic linking and exit costs from the single-test latency.
    lines = []
    started = ended = None
    for line in child.stdout:
        lines.append(line)
        if line.startswith("running 1 test"):
            started = now()
        if line.startswith("test result: "):
            ended = now()
    child.wait()
    if started is None or ended is None:
        violations.append(f"incomplete_case_output:{child.args[1]}")
        return "".join(lines), None
    return "".join(lines), ms(ended - started)


def run_case(target, root, binary, case):
    global test_status
    fixture = tmp / "case"
    fixture.mkdir()
    runtime = tmp / "runtime"
    runtime.mkdir(mode=0o700, exist_ok=True)
    env = dict(
        os.environ,
        TMPDIR=str(fixture),
        TEMP=str(fixture),
        TMP=str(fixture),
        XDG_RUNTIME_DIR=str(runtime),
    )
    try:
        with subprocess.Popen(
            [binary, case, "--exact", "--test-threads=1"],
            cwd=root,
            env=env,
            **({"start_new_session": True} if os.name == "posix" else {}),
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
        ) as child:
            process_groups.add(child.pid)
            output, elapsed = measure(child)
    finally:
        reset_fixture(fixture, target)
    status = re.search(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored;", output, re.M)
    counts = tuple(map(int, status.groups())) if status else ()
    outcome = {(1, 0, 0): "passed", (0, 0, 1): "ignored"}.get(counts, "failed")
    if child.returncode or outcome == "failed" or elapsed is None:
        outcome = "failed"
        test_status = 101
        print(output, file=sys.stderr)
    print(f"test {target}::{case} ... {outcome} ({elapsed} ms)", flush=True)
    cases.append(
        dict(target=target, case=case, status=outcome, durationMs=elapsed, budgetMs=budget(target))
    )
    return outcome


INTEGRATION_BUDGET_MS = 10_000 if os.name == "posix" else 30_000


def budget(target):
    if target.startswith(("skill-issue-domain::", "skill-issue-application::")):
        return 100
    return INTEGRATION_BUDGET_MS


def run_target(name, root, binary, filters):
    all_cases = discover(root, binary, [])
    selected = discover(root, binary, filters) if filters else all_cases
    filtered[name] = len(all_cases) - len(selected)
    for case in selected:
        if run_case(name, root, binary, case) == "failed":
            # A single diagnostic retry identifies flakes. The original failure
            # remains fatal and counts once in the suite results.
            run_case(name, root, binary, case)


def doc_tests(options, filters):
    global test_status
    command = ["cargo", "test", "--workspace", "--doc", "--no-fail-fast", *options, "--", *filters]
    docs = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    print(docs.stdout)
    test_status = test_status or process_status(docs.returncode)
    names = re.findall(r"^\s*(Doc-tests \S+)", docs.stdout, re.M)
    for name in names:
        filtered[name] = 0
    if re.search(r"^running [1-9]\d* tests?", docs.stdout, re.M):
        violations.append("unmeasured_doctests")


def distribution(rows):
    values = sorted(row["durationMs"] for row in rows)

    def percentile(pct):
        return values[math.ceil(len(values) * pct / 100) - 1] if values else 0

    return {"p50": percentile(50), "p95": percentile(95), "max": percentile(100)}


def case_metrics():
    attempts = collections.defaultdict(list)
    for row in cases:
        attempts[(row["target"], row["case"])].append(row["status"])
    retries = sum(len(group) - 1 for group in attempts.values())
    flakes = sum("passed" in group and "failed" in group for group in attempts.values())
    measured = [row for row in cases if row["durationMs"] is not None]
    slow = [row for row in measured if row["durationMs"] > row["budgetMs"]]
    times = distribution(measured)
    return dict(
        p50Ms=times["p50"],
        p95Ms=times["p95"],
        maxMs=times["max"],
        retryCount=retries,
        flakeCount=flakes,
        slowCount=len(slow),
        slowCases=slow,
        slowBudgetMs={"unit": 100, "integration": INTEGRATION_BUDGET_MS},
        caseLatencyMs=times,
        slowestCases=sorted(measured, key=lambda row: -row["durationMs"])[:5],
    )


def check_targets(executed):
    missing = [name for name in EXPECTED_NONEMPTY_TARGETS if name not in executed]
    empty = sorted(set(filtered) - set(executed) - INTENTIONAL_EMPTY_HARNESSES)
    if not executed:
        violations.append("zero_tests_executed")
    if sum(filtered.values()):
        violations.append(f"filtered_out_tests:{sum(filtered.values())}")
    if missing:
        violations.append("missing_or_empty_expected_targets:" + ",".join(missing))
    if empty:
        violations.append("unexpected_empty_targets:" + ",".join(empty))
    return dict(
        missingOrEmptyExpectedTargets=missing,
        unexpectedEmptyTargets=empty,
        intentionalEmptyHarnesses=sorted(INTENTIONAL_EMPTY_HARNESSES),
    )


def summary():
    results = {}
    suites = {name: dict(resetMs=ms(resets[name]), cases={}) for name in filtered}
    for row in cases:
        name, case = row["target"], row["case"]
        results.setdefault((name, case), row["status"])
        suites[name]["cases"].setdefault(case, []).append([row["status"], row["durationMs"]])
    counts = collections.Counter(results.values())
    executed = [name for (name, _), status in results.items() if status != "ignored"]
    targets = check_targets(executed)
    metrics = case_metrics()
    for key in ("retryCount", "flakeCount", "slowCount"):
        if metrics[key]:
            violations.append(f"{key}:{metrics[key]}")
    if residual:
        violations.append(f"leaked_resources:{len(residual)}")
    reset_ns = sum(resets.values())
    phases = dict(
        setup=ms(run_at - start),
        run=ms(end_run - run_at - reset_ns),
        reset=ms(reset_ns),
        teardown=ms(end - end_run),
        total=ms(end - start),
    )
    return dict(
        schemaVersion=3,
        suites=suites,
        setupMs=phases["setup"],
        runMs=phases["run"],
        resetMs=phases["reset"],
        teardownMs=phases["teardown"],
        suiteCount=len(filtered),
        testCount=len(executed),
        passed=counts["passed"],
        failed=counts["failed"],
        ignored=counts["ignored"],
        filteredOut=sum(filtered.values()),
        phaseDurationsMs=phases,
        leakedResourceCount=len(residual),
        remaining=len(residual),
        residualResources=residual,
        cargoExitCode=test_status,
        exitCode=test_status or (2 if violations else 0),
        t5Violations=violations,
        **targets,
        **metrics,
    )


def publish(report):
    path = os.environ.get("SKILL_ISSUE_TEST_SUMMARY_PATH")
    if path:
        try:
            Path(path).write_text(json.dumps(report, sort_keys=True) + "\n", encoding="utf8")
        except OSError as error:
            print(error, file=sys.stderr)
            report["t5Violations"].append("summary_write_failed")
            report["exitCode"] = report["exitCode"] or 1
    print("T5_TEST_SUMMARY " + json.dumps(report, sort_keys=True, separators=(",", ":")), flush=True)
    return report["exitCode"]


start = now()
run_at = tmp = None
test_status = 0
resets = collections.Counter()
violations, cases, residual = [], [], []
filtered = {}
process_groups = set()
try:
    path = Path(tempfile.mkdtemp(prefix="tmp."))
    if (
        not path.is_absolute()
        or path.is_symlink()
        or not path.is_dir()
        or not path.name.startswith("tmp.")
    ):
        raise ValueError("mkdtemp failed to return an absolute temporary directory")
    tmp = path.resolve(strict=True)
    cargo, filters = arguments(sys.argv[1:])
    binaries = artifacts(cargo)
    run_at = now()
    for target, (cwd, program) in sorted(binaries.items()):
        run_target(target, cwd, program, filters)
    doc_tests(cargo, filters)
except subprocess.CalledProcessError as error:
    print(error, error.stderr or "", file=sys.stderr)
    test_status = process_status(error.returncode)
except (Exception, KeyboardInterrupt) as error:
    print(f"Rust test runner failed: {error}", file=sys.stderr)
    test_status = 1
finally:
    end_run = now()
    run_at = run_at or end_run
    try:
        check_workers()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Worker check failed: {error}", file=sys.stderr)
        violations.append("worker_check_failed")
    if tmp is not None:
        try:
            runtime = tmp / "runtime"
            if runtime.exists():
                shutil.rmtree(runtime)
            residual.extend(str(entry) for entry in tmp.iterdir())
            tmp.rmdir()
        except OSError as error:
            print(f"Teardown failed: {error}", file=sys.stderr)
            violations.append("teardown_failed")
    end = now()
    code = publish(summary())
sys.exit(code)
PY
