#!/usr/bin/env python3
"""Audit tracked Python files for complexity, size, parameters, swallowed errors, and escapes."""

from __future__ import annotations

import ast
import io
import subprocess
import sys
import tokenize
from pathlib import Path

MAX_CC = 10
MAX_PARAMS = 6
MAX_SLOC = 80


def list_tracked_python(root: Path) -> list[Path]:
    """Return sorted tracked Python source paths across the entire repo (including dot-dirs)."""
    proc = subprocess.run(
        ["git", "ls-files", "-z", "--", "*.py"],
        cwd=root,
        capture_output=True,
        check=True,
    )
    items = [entry.decode("utf-8") for entry in proc.stdout.split(b"\0") if entry]
    return sorted(root / rel for rel in items if (root / rel).is_file())


def function_cc(node: ast.AST) -> int:
    """Compute cyclomatic complexity for a single function AST node."""
    cc = 1
    for sub in ast.walk(node):
        if isinstance(sub, (ast.If, ast.For, ast.AsyncFor, ast.While, ast.ExceptHandler, ast.IfExp, ast.With, ast.AsyncWith)):
            cc += 1
        elif isinstance(sub, ast.BoolOp):
            cc += len(sub.values) - 1
        elif isinstance(sub, ast.comprehension):
            cc += 1 + len(sub.ifs)
    return cc


def check_functions(rel: str, tree: ast.AST) -> list[str]:
    """Validate CC, parameter count, and line span for every function definition."""
    errors: list[str] = []
    for node in ast.walk(tree):
        if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            continue
        cc = function_cc(node)
        params = len(node.args.posonlyargs) + len(node.args.args) + len(node.args.kwonlyargs)
        span = (node.end_lineno or node.lineno) - node.lineno + 1
        if cc > MAX_CC:
            errors.append(f"{rel}:{node.lineno}: {node.name} CC={cc} exceeds {MAX_CC}")
        if params > MAX_PARAMS:
            errors.append(f"{rel}:{node.lineno}: {node.name} params={params} exceeds {MAX_PARAMS}")
        if span > MAX_SLOC:
            errors.append(f"{rel}:{node.lineno}: {node.name} lines={span} exceeds {MAX_SLOC}")
    return errors


def check_swallowed_errors(rel: str, tree: ast.AST) -> list[str]:
    """Flag bare except clauses, pass-only handlers, and contextlib.suppress calls."""
    errors: list[str] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.ExceptHandler):
            if node.type is None:
                errors.append(f"{rel}:{node.lineno}: bare except handler")
            elif len(node.body) == 1 and isinstance(node.body[0], ast.Pass):
                errors.append(f"{rel}:{node.lineno}: swallowed exception (pass-only handler)")
        elif isinstance(node, ast.Call):
            if isinstance(node.func, ast.Attribute) and node.func.attr == "suppress":
                errors.append(f"{rel}:{node.lineno}: contextlib.suppress hides exceptions")
    return errors


def check_suppression_comments(rel: str, text: str) -> list[str]:
    """Flag broad type: ignore and blanket noqa suppression comments."""
    errors: list[str] = []
    tokens = tokenize.generate_tokens(io.StringIO(text).readline)
    for tok in tokens:
        if tok.type != tokenize.COMMENT:
            continue
        comment = tok.string
        line_no = tok.start[0]
        if "# type: ignore" in comment and "# type: ignore[" not in comment:
            errors.append(f"{rel}:{line_no}: broad '# type: ignore' escape hatch")
        if "# noqa" in comment and "# noqa:" not in comment:
            errors.append(f"{rel}:{line_no}: blanket '# noqa' suppression")
    return errors


def audit_file(root: Path, path: Path) -> list[str]:
    """Run all Python hygiene checks on a single file."""
    rel = path.relative_to(root).as_posix()
    text = path.read_text(encoding="utf-8")
    tree = ast.parse(text, filename=rel)
    errors = check_functions(rel, tree)
    errors.extend(check_swallowed_errors(rel, tree))
    errors.extend(check_suppression_comments(rel, text))
    return errors


def main() -> int:
    """Audit all tracked Python files and exit non-zero on any violation."""
    root = Path(__file__).resolve().parents[2]
    files = list_tracked_python(root)
    errors: list[str] = []
    for path in files:
        errors.extend(audit_file(root, path))
    if errors:
        for msg in errors:
            print(f"error: python-hygiene: {msg}", file=sys.stderr)
        print(f"python-hygiene: {len(errors)} violation(s) across {len(files)} file(s)", file=sys.stderr)
        return 1
    print(f"python-hygiene: ok ({len(files)} Python file(s) evaluated, 0 violation(s))")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
