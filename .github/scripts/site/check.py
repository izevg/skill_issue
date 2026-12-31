"""Link, anchor, sitemap, and SEO verification for the built mdBook site."""

from __future__ import annotations

import html.parser
import os
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Callable


class Page(html.parser.HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.links: list[str] = []
        self.ids: set[str] = set()
        self.canonicals: list[str] = []
        self.descriptions: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr_map = dict(attrs)
        self._collect_meta(tag, attr_map)
        for key in ("id", "name"):
            if attr_map.get(key):
                self.ids.add(attr_map[key] or "")
        if tag in ("a", "img", "link", "script", "source"):
            for key in ("href", "src"):
                if attr_map.get(key):
                    self.links.append(attr_map[key] or "")

    def _collect_meta(self, tag: str, attr_map: dict[str, str | None]) -> None:
        if (
            tag == "link"
            and attr_map.get("rel") == "canonical"
            and attr_map.get("href")
        ):
            self.canonicals.append(attr_map["href"] or "")
        if (
            tag == "meta"
            and (attr_map.get("name") or "").lower() == "description"
            and attr_map.get("content")
        ):
            self.descriptions.append(attr_map["content"] or "")


def parse(path: Path) -> Page:
    page = Page()
    page.feed(path.read_text(encoding="utf-8"))
    return page


def canonical_url(site_url: str, rel_html: str) -> str:
    return f"{site_url}/" if rel_html == "index.html" else f"{site_url}/{rel_html}"


def resolve_target(
    book: Path, site_url: str, external: re.Pattern[str], base: Path, target: str
) -> tuple[Path, str] | None:
    if target.startswith(site_url):
        target = target[len(site_url) :] or "/"
    elif external.match(target) and not target.startswith("#"):
        return None
    path, _, fragment = target.partition("#")
    if not path:
        return base, fragment
    found = (book / path.lstrip("/")) if path.startswith("/") else (base.parent / path)
    found = Path(os.path.normpath(found))
    return (found / "index.html" if found.is_dir() else found), fragment


def check_html_link(
    book: Path,
    site_url: str,
    external: re.Pattern[str],
    file: Path,
    link: str,
    page_of: Callable[[Path], Page],
) -> str | None:
    if link.startswith("/") and not link.startswith("//"):
        return f"{file.relative_to(book)}: root-relative link {link}"
    if link.startswith("http") and not link.startswith(site_url):
        return None
    hit = resolve_target(book, site_url, external, file, link)
    if hit is None:
        return None
    found, fragment = hit
    if not found.is_file():
        return f"{file.relative_to(book)}: broken link {link}"
    if fragment and found.suffix == ".html" and fragment not in page_of(found).ids:
        return f"{file.relative_to(book)}: missing anchor {link}"
    return None


def check_markdown_links(
    book: Path, site_url: str, link_re: re.Pattern[str], external: re.Pattern[str]
) -> list[str]:
    problems: list[str] = []
    for file in sorted(book.rglob("*.md")):
        fenced = False
        for line in file.read_text(encoding="utf-8").splitlines():
            if line.lstrip().startswith(("```", "~~~")):
                fenced = not fenced
                continue
            if fenced:
                continue
            for match in link_re.finditer(line):
                target = match.group(2)
                if external.match(target) and not target.startswith(site_url):
                    continue
                hit = resolve_target(book, site_url, external, file, target)
                if hit and not hit[0].exists():
                    problems.append(f"{file.relative_to(book)}: broken link {target}")
    return problems


def check_sitemap(book: Path, expected_urls: set[str]) -> list[str]:
    sitemap_path = book / "sitemap.xml"
    if not sitemap_path.is_file():
        return []
    try:
        tree = ET.parse(sitemap_path)
    except ET.ParseError as error:
        return [f"sitemap.xml invalid XML: {error}"]
    ns = {"sm": "http://www.sitemaps.org/schemas/sitemap/0.9"}
    listed = {node.text for node in tree.findall(".//sm:url/sm:loc", ns) if node.text}
    problems: list[str] = []
    if expected_urls - listed:
        problems.append(
            f"sitemap.xml missing URLs: {', '.join(sorted(expected_urls - listed))}"
        )
    if listed - expected_urls:
        problems.append(
            f"sitemap.xml unexpected URLs: {', '.join(sorted(listed - expected_urls))}"
        )
    return problems


def check_seo_metadata(
    book: Path,
    site_url: str,
    seo_pages: list[Path],
    page_of: Callable[[Path], Page],
) -> list[str]:
    problems: list[str] = []
    expected_urls: set[str] = set()
    for file in seo_pages:
        rel_html = file.relative_to(book).as_posix()
        expected = canonical_url(site_url, rel_html)
        expected_urls.add(expected)
        parsed = page_of(file)
        if parsed.canonicals != [expected]:
            problems.append(
                f"{rel_html}: expected canonical {expected}, got {parsed.canonicals}"
            )
        if len(parsed.descriptions) != 1 or not parsed.descriptions[0].strip():
            problems.append(
                f"{rel_html}: expected one non-empty meta description, got {parsed.descriptions}"
            )
    problems.extend(check_sitemap(book, expected_urls))
    robots_path = book / "robots.txt"
    if (
        robots_path.is_file()
        and f"Sitemap: {site_url}/sitemap.xml"
        not in robots_path.read_text(encoding="utf-8")
    ):
        problems.append("robots.txt missing expected Sitemap directive")
    return problems


def check(
    book: Path,
    site_url: str,
    link_re: re.Pattern[str],
    external: re.Pattern[str],
    seo_pages: list[Path],
) -> None:
    problems: list[str] = []
    pages: dict[Path, Page] = {}

    def page_of(path: Path) -> Page:
        if path not in pages:
            pages[path] = parse(path)
        return pages[path]

    for file in sorted(book.rglob("*.html")):
        if file.name in ("404.html", "print.html"):
            continue
        for link in page_of(file).links:
            issue = check_html_link(book, site_url, external, file, link, page_of)
            if issue:
                problems.append(issue)
    problems.extend(check_markdown_links(book, site_url, link_re, external))
    for name in (
        "llms.txt",
        "llms-full.txt",
        "sitemap.xml",
        "robots.txt",
        "index.md",
        "docs-index.md",
        "harness/agents.md",
    ):
        if not (book / name).is_file():
            problems.append(f"missing published file {name}")
    problems.extend(check_seo_metadata(book, site_url, seo_pages, page_of))
    if problems:
        print("\n".join(sorted(set(problems))), file=sys.stderr)
        sys.exit(1)
    print(f"site check: ok ({len(pages)} pages with links and SEO metadata checked)")
