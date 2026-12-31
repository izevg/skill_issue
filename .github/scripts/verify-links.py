#!/usr/bin/env python3
# /// script
# requires-python = ">=3.13"
# dependencies = ["cmarkgfm==2025.10.22"]
# ///
"""Validate links and heading anchors in tracked GitHub Flavored Markdown."""

from __future__ import annotations

import re
import subprocess
import sys
import unicodedata
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit

from cmarkgfm import github_flavored_markdown_to_html
from cmarkgfm.cmark import Options

HEADINGS = frozenset(f"h{level}" for level in range(1, 7))
LINK_ATTRIBUTES = {"a": "href", "img": "src"}
EXTERNAL_SCHEME = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")
# HTML is parsed for links only. It is never executed or fetched.
GFM_OPTIONS = Options.CMARK_OPT_SOURCEPOS | Options.CMARK_OPT_UNSAFE


def collect_markdown_files(root: Path) -> list[Path]:
    """Return every tracked Markdown file in the repository (including CLAUDE.md)."""
    proc = subprocess.run(
        ["git", "ls-files", "-z", "--", "*.md"],
        cwd=root,
        capture_output=True,
        check=True,
    )
    items = [
        entry.decode("utf-8")
        for entry in proc.stdout.split(b"\0")
        # mdBook SUMMARY.md links resolve inside target/site/src/ and are verified by site.py check.
        if entry and entry != b"site/SUMMARY.md"
    ]
    return sorted(root / rel for rel in items if (root / rel).is_file())


def slugify_gfm(heading: str) -> str:
    """Convert visible heading text into a GitHub heading anchor."""
    slug: list[str] = []
    for char in heading.lower():
        if char.isspace():
            slug.append("-")
        elif char in "-_" or unicodedata.category(char).startswith(("L", "M", "N")):
            slug.append(char)
    return "".join(slug)


class MarkdownElements(HTMLParser):
    """Read links, images, and heading text from cmark-gfm's rendering."""

    def __init__(self, path: Path) -> None:
        super().__init__()
        self.links: list[tuple[int, str]] = []
        self.anchors: set[str] = set()
        self._anchor_counts: dict[str, int] = {}
        self._heading_text: list[str] | None = None
        self._source_line = 1
        self._rendered_line = 1
        self.feed(
            github_flavored_markdown_to_html(
                path.read_text(encoding="utf-8"), GFM_OPTIONS
            )
        )
        self.close()

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attributes = dict(attrs)
        rendered_line, _ = self.getpos()
        sourcepos = attributes.get("data-sourcepos", "") or ""
        line = sourcepos.split(":", 1)[0]
        if line.isascii() and line.isdecimal():
            self._source_line = int(line)
            self._rendered_line = rendered_line
        if tag in HEADINGS:
            self._heading_text = []
        target = attributes.get(LINK_ATTRIBUTES.get(tag, ""))
        if target:
            self.links.append(
                (
                    self._source_line + rendered_line - self._rendered_line,
                    target.strip(),
                )
            )

    def handle_data(self, data: str) -> None:
        if self._heading_text is not None:
            self._heading_text.append(data)

    def handle_endtag(self, tag: str) -> None:
        if tag not in HEADINGS or self._heading_text is None:
            return
        base = slugify_gfm("".join(self._heading_text))
        self._heading_text = None
        suffix = self._anchor_counts.get(base, 0)
        anchor = base if suffix == 0 else f"{base}-{suffix}"
        while anchor in self.anchors:
            suffix += 1
            anchor = f"{base}-{suffix}"
        self.anchors.add(anchor)
        self._anchor_counts[base] = suffix + 1


def check_target(
    root: Path, source: Path, target: str, documents: dict[Path, MarkdownElements]
) -> str | None:
    """Validate one relative link target and optional heading anchor."""
    url = urlsplit(target)
    path_part = unquote(url.path)
    resolved = (source.parent / path_part).resolve() if path_part else source.resolve()
    if not resolved.is_relative_to(root):
        return f"link escapes repository root: {target}"
    if not resolved.exists():
        return f"missing link target: {target}"
    if not url.fragment:
        return None
    if resolved.suffix.lower() != ".md" or not resolved.is_file():
        return f"anchor on non-Markdown target: {target}"
    if resolved not in documents:
        documents[resolved] = MarkdownElements(resolved)
    if unquote(url.fragment).lower() not in documents[resolved].anchors:
        return f"missing anchor '#{url.fragment}' in {resolved.relative_to(root)}"
    return None


def is_relative(target: str) -> bool:
    """Skip empty targets and external URI schemes."""
    return (
        bool(target)
        and not target.startswith("//")
        and not EXTERNAL_SCHEME.match(target)
    )


def main() -> int:
    """Scan all tracked Markdown files and exit nonzero on any broken link or anchor."""
    root = Path(__file__).resolve().parents[2]
    files = collect_markdown_files(root)
    documents = {path: MarkdownElements(path) for path in files}
    checked = 0
    broken = 0
    for path in files:
        for line_no, target in documents[path].links:
            if not is_relative(target):
                continue
            checked += 1
            error = check_target(root, path, target, documents)
            if error:
                broken += 1
                print(f"{path.relative_to(root)}:{line_no}: {error}", file=sys.stderr)
    if broken:
        print(
            f"verify-links: {broken} broken link(s) across {len(files)} file(s)",
            file=sys.stderr,
        )
        return 1
    print(f"verify-links: ok ({checked} relative link(s) across {len(files)} file(s))")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
