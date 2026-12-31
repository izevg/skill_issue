#!/usr/bin/env python3
"""Fail-closed verifier for formal/z3/ SMT-LIB2 models and Z3py proof suites."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True

DEFAULT_ROOT = Path(__file__).resolve().parent
ALLOWED_COMMANDS = frozenset(
    b"set-logic declare-sort define-sort declare-const declare-fun "
    b"declare-datatype declare-datatypes define-fun".split()
)
TOKEN_RE = re.compile(
    rb'\s+|;[^\n]*|"(?:[^"]|"")*"|\|[^|\\]*\||[()]|[^\s();"|\\]+|.',
    re.DOTALL,
)
OBLIGATION_RE = re.compile(rb"obl_([A-Za-z0-9][A-Za-z0-9_-]*)")


def find_z3_binary():
    found = shutil.which("z3")
    if found:
        return found
    fallback = Path("/opt/homebrew/bin/z3")
    if fallback.is_file():
        return str(fallback)
    raise SystemExit("error: z3 binary not found in PATH or /opt/homebrew/bin/z3")


def _unique_object(pairs):
    members = {}
    for key, value in pairs:
        if key in members:
            raise SystemExit(f"error: duplicate manifest key {key!r}")
        members[key] = value
    return members


def load_manifest(root):
    manifest_path = root / "manifest.json"
    _require_regular_under_root(root, manifest_path)
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"), object_pairs_hook=_unique_object)
    except json.JSONDecodeError as error:
        raise SystemExit(f"error: invalid manifest JSON: {error}") from error
    if not isinstance(data, dict):
        raise SystemExit("error: manifest root must be a JSON object")
    smt_models, py_obligations = data.get("smt_models"), data.get("py_obligations")
    if not isinstance(smt_models, dict) or not smt_models:
        raise SystemExit("error: manifest smt_models must be a non-empty object")
    if not isinstance(py_obligations, dict) or not py_obligations:
        raise SystemExit("error: manifest py_obligations must be a non-empty object")
    return smt_models, py_obligations


def _require_regular_under_root(root, path):
    if path.is_symlink() or not path.is_file():
        raise SystemExit(f"error: expected regular non-symlink file: {path}")
    try:
        path.resolve(strict=True).relative_to(root)
    except ValueError as error:
        raise SystemExit(f"error: path escapes suite root {root}: {path}") from error


def _walk_error(error):
    raise SystemExit(f"error: cannot walk suite directory: {error}") from error


def _classify_file(root, entry, smt_files, py_files):
    rel = entry.relative_to(root).as_posix()
    _require_regular_under_root(root, entry)
    name = entry.name
    if name.startswith("."):
        raise SystemExit(f"error: hidden file forbidden: {rel}")
    if name.endswith(".smt2"):
        smt_files.add(rel)
    elif name.endswith(".py") and rel != "verify.py":
        if not name.endswith("_proofs.py"):
            raise SystemExit(f"error: stray Python file forbidden: {rel}")
        py_files.add(rel)


def discover_suite(raw_root):
    if raw_root.is_symlink() or not raw_root.is_dir():
        raise SystemExit(f"error: suite root must be a real directory: {raw_root}")
    root = raw_root.resolve()
    smt_files, py_files = set(), set()
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False, onerror=_walk_error):
        cur = Path(dirpath)
        for name in dirnames:
            sub = cur / name
            if sub.is_symlink():
                raise SystemExit(f"error: symlink directory forbidden: {sub.relative_to(root)}")
            if name.startswith("."):
                raise SystemExit(f"error: hidden directory forbidden: {sub.relative_to(root)}")
        for name in filenames:
            _classify_file(root, cur / name, smt_files, py_files)
    return smt_files, py_files


def _smt_tokens(path, model):
    for match in TOKEN_RE.finditer(model):
        token = match.group()
        if token in (b'"', b"|", b"\\"):
            raise ValueError(f"{path}: malformed SMT-LIB token {token!r}")
        if not token.isspace() and not token.startswith(b";"):
            yield token


def _smt_command_heads(path, model):
    depth, head = 0, []
    for token in _smt_tokens(path, model):
        if token == b"(" and depth == 0:
            head = []
        elif depth == 0:
            raise ValueError(f"{path}: malformed SMT-LIB model near {token!r}")
        elif len(head) < 5:
            head.append(token)
        depth += (token == b"(") - (token == b")")
        if depth == 0:
            yield head
    if depth:
        raise ValueError(f"{path}: unbalanced SMT-LIB commands")


def _smt_obligation_id(path, head):
    if not head or head[0] not in ALLOWED_COMMANDS:
        raise ValueError(f"{path}: forbidden model command {head[:1]}")
    nullary_bool = head[0] == b"define-fun" and head[2:] == [b"(", b")", b"Bool"]
    if len(head) < 2 or not (nullary_bool or head[1].strip(b"|").startswith(b"obl_")):
        return None
    match = OBLIGATION_RE.fullmatch(head[1])
    if not nullary_bool or not match:
        raise ValueError(f"{path}: expected unquoted nullary Boolean obligation: {head}")
    return match[1].decode("ascii")


def validate_smt_model(path, model):
    if b"\r" in model or b"\0" in model:
        raise ValueError(f"{path}: invalid line ending or NUL in SMT-LIB model")
    obligations = set()
    for head in _smt_command_heads(path, model):
        obligation = _smt_obligation_id(path, head)
        if obligation is None:
            continue
        if obligation in obligations:
            raise ValueError(f"{path}: duplicate SMT obligation {obligation}")
        obligations.add(obligation)
    return obligations


def _check_exact_set(label, expected, actual):
    missing, extra = sorted(expected - actual), sorted(actual - expected)
    if missing or extra:
        raise SystemExit(
            f"error: {label} mismatch against manifest (missing={missing}, extra={extra})"
        )


def _smt_manifest_ids(path, entries):
    if not isinstance(entries, list) or not entries:
        raise SystemExit(f"error: manifest entries for {path} must be non-empty")
    if any(not isinstance(e, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", e) for e in entries):
        raise SystemExit(f"error: invalid SMT obligation ID in manifest for {path}")
    if len(set(entries)) != len(entries):
        raise SystemExit(f"error: duplicate SMT obligation ID in manifest for {path}")
    return entries


def _run_smt_obligation(z3_bin, rel, model, obligation):
    query = f"\n(assert (not obl_{obligation}))\n(check-sat)\n".encode("ascii")
    proc = subprocess.run([z3_bin, "-in", "-smt2"], input=model + query, capture_output=True, check=False)
    if proc.returncode != 0 or proc.stderr or proc.stdout != b"unsat\n":
        raise SystemExit(
            f"FAIL {rel} [{obligation}]: exit={proc.returncode} stdout={proc.stdout!r} stderr={proc.stderr!r}"
        )
    print(f"[PASS] {rel} [{obligation}]: unsat")


def run_smt_suite(root, z3_bin, manifest_models, on_disk):
    _check_exact_set("smt_models", set(manifest_models), on_disk)
    count = 0
    for rel, entries in manifest_models.items():
        path = root / rel
        _require_regular_under_root(root, path)
        expected = _smt_manifest_ids(rel, entries)
        model = path.read_bytes().replace(b"\r\n", b"\n")
        try:
            actual = validate_smt_model(path, model)
        except ValueError as error:
            raise SystemExit(f"error: {error}") from error
        _check_exact_set(rel, set(expected), actual)
        for obligation in expected:
            _run_smt_obligation(z3_bin, rel, model, obligation)
        count += len(expected)
    return count


def load_module_checks(path):
    spec = importlib.util.spec_from_file_location(f"z3suite_{path.parent.name}_{path.stem}", path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"error: cannot load module {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.build_checks()


def format_witness(solver):
    model = solver.model()
    decls = sorted(model.decls(), key=lambda d: d.name())
    pairs = [f"{d.name()}={model[d]}" for d in decls[:6]]
    return ", ".join(pairs) if pairs else "<empty-model>"


def _parse_expected_obligations(rel, entries):
    if not isinstance(entries, list) or not entries:
        raise SystemExit(f"error: manifest entries for {rel} must be non-empty")
    expected = {}
    for entry in entries:
        oid, verdict = entry.get("id"), entry.get("expected")
        if not oid or oid in expected or verdict not in ("unsat", "sat"):
            raise SystemExit(f"error: invalid or duplicate manifest entry in {rel}: {entry}")
        expected[oid] = verdict
    return expected


def _run_module_checks(rel, path, expected_map):
    actual_map = {}
    for name, verdict, builder in load_module_checks(path):
        if name in actual_map:
            raise SystemExit(f"error: duplicate obligation {name!r} in {rel}")
        actual_map[name] = (verdict, builder)
    _check_exact_set(rel, set(expected_map), set(actual_map))
    counts = [0, 0, 0]
    for name, want in expected_map.items():
        declared, builder = actual_map[name]
        if declared != want:
            raise SystemExit(f"error: verdict mismatch for {name}: manifest={want}, module={declared}")
        solver = builder()
        got = str(solver.check())
        if got != want:
            raise SystemExit(f"FAIL {rel} [{name}]: expected {want}, got {got}")
        if want == "unsat":
            print(f"[PASS] {name}: unsat")
            counts[0] += 1
        elif name.startswith("WIT-"):
            print(f"[PASS] {name}: sat (witness: {format_witness(solver)})")
            counts[2] += 1
        else:
            print(f"[PASS] {name}: sat (witness: {format_witness(solver)})")
            counts[1] += 1
    return tuple(counts)


def run_py_suite(root, py_obligations, on_disk):
    _check_exact_set("py_modules", set(py_obligations), on_disk)
    totals = [0, 0, 0]
    for rel, entries in py_obligations.items():
        path = root / rel
        _require_regular_under_root(root, path)
        expected_map = _parse_expected_obligations(rel, entries)
        t_cnt, n_cnt, w_cnt = _run_module_checks(rel, path, expected_map)
        totals[0] += t_cnt
        totals[1] += n_cnt
        totals[2] += w_cnt
    return tuple(totals)


def parse_args():
    parser = argparse.ArgumentParser(description="Verify formal/z3 SMT2 and Z3py suites.")
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT)
    return parser.parse_args()


def main():
    args = parse_args()
    root = args.root.resolve()
    z3_bin = find_z3_binary()
    smt_files, py_files = discover_suite(args.root)
    smt_models, py_obligations = load_manifest(root)
    smt_count = run_smt_suite(root, z3_bin, smt_models, smt_files)
    thm_count, neg_count, wit_count = run_py_suite(root, py_obligations, py_files)
    print(
        f"Z3 verification OK: {smt_count} SMT obligations (unsat) across {len(smt_models)} models, "
        f"{thm_count} z3py theorems (unsat), {neg_count} negative controls (sat), "
        f"{wit_count} positive witnesses (sat)"
    )


if __name__ == "__main__":
    main()
