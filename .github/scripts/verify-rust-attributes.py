#!/usr/bin/env python3
"""Reject blanket lint suppressions in tracked Rust attributes."""

from __future__ import annotations

import re
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path

TOKEN = re.compile(
    r"(?P<block>/\*)|(?P<line>//[^\n]*)|(?P<raw>[bc]?r(?P<hashes>\#*)\")"
    r"|(?P<literal>\"(?:[^\"\\]|\\[\s\S])*\"|'(?:[^'\\\n]|\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|[^\n]))')"
    r"|(?:r#)?\w+|::|\S"
)
COMMENT_DELIMITER = re.compile(r"/\*|\*/")
CLOSERS = {"(": ")", "[": "]", "{": "}"}
BLANKET_LINTS = {("clippy", "::", "all"), ("warnings",)}


def block_comment_end(source: str, start: int) -> int:
    depth = 1
    for delimiter in COMMENT_DELIMITER.finditer(source, start):
        depth += 1 if delimiter[0] == "/*" else -1
        if depth == 0:
            return delimiter.end()
    raise ValueError("unterminated Rust block comment")


def rust_tokens(source: str) -> Iterator[tuple[str, int]]:
    cursor = 0
    while match := TOKEN.search(source, cursor):
        cursor = match.end()
        if match["block"]:
            cursor = block_comment_end(source, cursor)
        elif match["raw"]:
            end = '"' + match["hashes"]
            close = source.find(end, cursor)
            if close == -1:
                raise ValueError("unterminated Rust raw string")
            cursor = close + len(end)
            yield "<literal>", match.start()
        elif not match["line"]:
            token = "<literal>" if match["literal"] else match[0].removeprefix("r#")
            yield token, match.start()


def meta_items(tokens: list[str], start: int) -> Iterator[list[str]]:
    """Split an attribute's arguments at commas outside nested token groups."""
    closers: list[str] = []
    item_start = start
    for index in range(start, len(tokens)):
        token = tokens[index]
        if token in CLOSERS:
            closers.append(CLOSERS[token])
        elif token in CLOSERS.values():
            if not closers:
                yield tokens[item_start:index]
                return
            if token != closers.pop():
                raise ValueError("unbalanced Rust attribute")
        elif token == "," and not closers:
            yield tokens[item_start:index]
            item_start = index + 1
    raise ValueError("unterminated Rust attribute")


def is_blanket_attr(tokens: list[str], start: int) -> bool:
    if tokens[start + 1 : start + 2] != ["("]:
        return False
    items = meta_items(tokens, start + 2)
    match tokens[start]:
        case "allow" | "expect":
            return any(tuple(lint) in BLANKET_LINTS for lint in items)
        case "cfg_attr":
            next(items)  # Predicate precedes the attributes.
            return any(is_blanket_attr(item, 0) for item in items if item)
        case _:
            return False


def blanket_attr_lines(source: str) -> Iterator[int]:
    lexed = list(rust_tokens(source))
    tokens = [token for token, _ in lexed]
    for index, (token, offset) in enumerate(lexed):
        if token != "#":
            continue
        bracket = index + 2 if tokens[index + 1 : index + 2] == ["!"] else index + 1
        if tokens[bracket : bracket + 1] == ["["] and is_blanket_attr(
            tokens, bracket + 1
        ):
            yield source.count("\n", 0, offset) + 1


def main() -> int:
    paths = subprocess.check_output(["git", "ls-files", "-z", "--", "*.rs"]).split(
        b"\0"
    )
    violated = False
    for entry in filter(None, paths):
        path = Path(entry.decode("utf-8"))
        for line in blanket_attr_lines(path.read_text(encoding="utf-8")):
            print(
                f"error: supplemental hygiene violation [rust-blanket-allow]: {path}:{line}",
                file=sys.stderr,
            )
            violated = True
    return int(violated)


if __name__ == "__main__":
    raise SystemExit(main())
