#!/usr/bin/env python3
"""Assemble, finish, and verify the skill-issue mdBook documentation site.

site.py assemble   copy docs/, README.md, and site/ into target/site/
site.py finish     inject SEO metadata, sitemap, robots, raw markdown, and llms*.txt
site.py check      verify every internal link, anchor, and SEO artifact in target/site/book/
"""

from __future__ import annotations

import html
import importlib.util
import os
import re
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Callable

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "target" / "site"
SRC = OUT / "src"
BOOK = OUT / "book"
SITE_URL = os.environ.get(
    "SKILL_ISSUE_SITE_URL", "https://izevg.github.io/skill_issue"
).rstrip("/")
REPO_URL = "https://github.com/izevg/skill_issue"

LINK = re.compile(r"(\]\()([^)\s]+)((?:\s+\"[^\"]*\")?\))")
SRC_ATTR = re.compile(r"""(\b(?:src|href)=")([^"]+)(")""")
EXTERNAL = re.compile(r"^(?:[a-z][a-z0-9+.-]*:|//|#)", re.I)

BOOK_DESCRIPTION = (
    "Continuous dynamic skill activation for AI coding agents: single-binary Rust runtime with "
    "SQLite WAL+FTS5, /v1/systemone coherence scoring, native harness hooks, and stdio MCP."
)

DESCRIPTIONS = {
    "README.md": "continuous dynamic skill activation for AI coding agents, quick start, benchmarks, and formal verification",
    "docs-index.md": "documentation map and reading order by role for skill-issue",
    "harness/matrix.md": "compatibility matrix for all 11 agent harnesses and 3 companion integrations",
    "harness/agents.md": "step-by-step agent installation and configuration procedure",
    "harness/protocol.md": "hook payload normalization, anti-bypass SessionStart policy, and fail-open framing",
    "harness/uninstall.md": "non-destructive uninstall procedure and per-harness cleanup verification",
    "harness/plugins/orca.md": "Orca companion sidebar plugin with SSE, WSL, and remote SSH support",
    "harness/plugins/vscode-cursor.md": "VS Code and Cursor workspace sidebar dashboard extension",
    "harness/plugins/t3code.md": "T3 Code Browser panel integration for the local skill-issue dashboard",
    "harness/plugins/runtime-plugins.md": "runtime plugins for opencode, Hermes Agent, Pi, and OpenClaw",
    "arch/overview.md": "DDD, Clean, and Hexagonal workspace architecture and push/pull core",
    "arch/storage-and-cache.md": "SQLite WAL+FTS5 schema, scoped shadowing, caches, and durable backups",
    "arch/systemone-protocol.md": "mandatory /v1/systemone wire protocol, privacy policy, and circuit breaker",
    "arch/baseline-scoring.md": "clean-room baseline scoring anchor and comparison boundaries",
    "specs/index.md": "index of formal domain, retrieval, governance, and transport specifications",
    "specs/interfaces/mcp-and-cli.md": "stdio MCP JSON-RPC tool contracts, session_token binding, and CLI registry",
    "benchmarks/phase2-retrieval-benchmark.md": "measured offline Stage 1 EN/RU retrieval benchmark and cold CLI latency",
    "recipes/formal-verification.md": "Lean 4, Z3/Z3py, and Specular TLA+/TLC formal verification gate",
    "recipes/anti-slop.md": "Hookah slop 0, Polyscan, Python/shell hygiene, and Rule of Four",
    "recipes/testing-and-mutants.md": "T1-T9 testing policy and sharded cargo-mutants verification",
    "recipes/gitflow-and-release.md": "Gitflow branching, Conventional Commits, git-cliff semver, and supply chain",
    "changelog.md": "release changelog generated from Conventional Commits",
}

CHANGELOG_BODY = """\
{% if version %}## {{ version | trim_start_matches(pat="v") }} ({{ timestamp | date(format="%Y-%m-%d") }})
{% else %}## Unreleased
{% endif %}\
{% for group, commits in commits | group_by(attribute="group") %}
### {{ group | striptags | trim | upper_first }}

{% for commit in commits %}\
- {% if commit.scope %}**{{ commit.scope }}**: {% endif %}\
{% if commit.breaking %}**BREAKING** {% endif %}\
{{ commit.message | upper_first }} \
([`{{ commit.id | truncate(length=7, end="") }}`](https://github.com/izevg/skill_issue/commit/{{ commit.id }}))
{% endfor %}\
{% endfor %}
"""


def map_target(target: str, mapper: Callable[[str], str]) -> str:
    if EXTERNAL.match(target):
        return target
    path, sep, fragment = target.partition("#")
    return mapper(path) + sep + fragment


def rewrite_links(text: str, mapper: Callable[[str], str]) -> str:
    out: list[str] = []
    fenced = False
    for line in text.split("\n"):
        if line.lstrip().startswith(("```", "~~~")):
            fenced = not fenced
        elif not fenced:
            line = LINK.sub(
                lambda m: m.group(1) + map_target(m.group(2), mapper) + m.group(3), line
            )
            line = SRC_ATTR.sub(
                lambda m: m.group(1) + map_target(m.group(2), mapper) + m.group(3), line
            )
        out.append(line)
    return "\n".join(out)


def to_book_link(repo_file: str) -> Callable[[str], str]:
    here = Path(repo_file).parent
    new_here = here.relative_to("docs") if here.parts[:1] == ("docs",) else Path(".")

    def mapper(path: str) -> str:
        if not path:
            return path
        resolved = Path(os.path.normpath(here / path))
        if resolved == Path("README.md"):
            return Path(os.path.relpath("index.md", new_here)).as_posix()
        target = ROOT / resolved
        if resolved.parts[:1] == ("docs",) and target.is_file():
            book_rel = (
                Path("docs-index.md")
                if resolved == Path("docs/index.md")
                else resolved.relative_to("docs")
            )
            return Path(os.path.relpath(book_rel, new_here)).as_posix()
        if target.is_dir():
            return f"{REPO_URL}/tree/main/{resolved.as_posix()}"
        if target.exists():
            return f"{REPO_URL}/blob/main/{resolved.as_posix()}"
        return path

    return mapper


def to_absolute_link(src_file: str) -> Callable[[str], str]:
    here = Path(src_file).parent

    def mapper(path: str) -> str:
        if not path:
            return path
        resolved = Path(os.path.normpath(here / path)).as_posix()
        return f"{SITE_URL}/{'index.md' if resolved == 'README.md' else resolved}"

    return mapper


def changelog() -> str:
    command = [
        *shlex.split(os.environ.get("CLIFF", "git-cliff")),
        "--config",
        str(ROOT / ".github" / "cliff.toml"),
        "--body",
        CHANGELOG_BODY,
        "--strip",
        "all",
    ]
    try:
        done = subprocess.run(
            command, cwd=ROOT, capture_output=True, text=True, check=True
        )
    except (OSError, subprocess.CalledProcessError) as error:
        detail = getattr(error, "stderr", "") or error
        sys.exit(
            f"site: git-cliff failed (install it with mise; CI needs fetch-depth 0): {detail}"
        )
    body = re.sub(r"\n{3,}", "\n\n", done.stdout.replace("\n## ", "\n\n## ")).strip()
    return (
        "# Changelog\n\nGenerated from Conventional Commits at build time.\n\n"
        + (body or "No releasable changes yet.")
        + "\n"
    )


def copy_docs() -> None:
    docs_root = ROOT / "docs"
    for source in sorted(docs_root.rglob("*")):
        if not source.is_file():
            continue
        rel = source.relative_to(docs_root)
        dest_rel = Path("docs-index.md") if rel == Path("index.md") else rel
        dest = SRC / dest_rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        if source.suffix == ".md":
            text = source.read_text(encoding="utf-8")
            dest.write_text(
                rewrite_links(text, to_book_link(f"docs/{rel.as_posix()}")),
                encoding="utf-8",
            )
        else:
            shutil.copy2(source, dest)


def assemble() -> None:
    if OUT.exists():
        shutil.rmtree(OUT)
    SRC.mkdir(parents=True)
    copy_docs()
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    (SRC / "README.md").write_text(
        rewrite_links(readme, to_book_link("README.md")), encoding="utf-8"
    )
    (SRC / "changelog.md").write_text(changelog(), encoding="utf-8")
    shutil.copy2(ROOT / "site" / "SUMMARY.md", SRC / "SUMMARY.md")
    shutil.copy2(ROOT / "site" / "book.toml", OUT / "book.toml")
    shutil.copytree(ROOT / "site" / "theme", OUT / "theme")
    shutil.copy2(ROOT / "docs" / "assets" / "icon.svg", OUT / "theme" / "favicon.svg")


def summary_entries() -> list[tuple[str, str, str]]:
    section = "Overview"
    entries: list[tuple[str, str, str]] = []
    for line in (SRC / "SUMMARY.md").read_text(encoding="utf-8").splitlines():
        heading = re.match(r"^#\s+(.+)$", line)
        item = re.match(r"^\s*(?:[-*]\s+)?\[([^\]]+)\]\(([^)]+)\)", line)
        if heading:
            title = heading.group(1).strip()
            section = "Overview" if title == "Summary" else title
        elif item:
            entries.append((section, item.group(1), item.group(2)))
    return entries


def raw_url(path: str) -> str:
    return f"{SITE_URL}/{'index.md' if path == 'README.md' else path}"


def canonical_url(rel_html: str) -> str:
    return f"{SITE_URL}/" if rel_html == "index.html" else f"{SITE_URL}/{rel_html}"


def page_description(rel_html: str) -> str:
    if rel_html == "index.html":
        return DESCRIPTIONS.get("README.md", BOOK_DESCRIPTION)
    md_key = rel_html[:-5] + ".md" if rel_html.endswith(".html") else rel_html
    return DESCRIPTIONS.get(md_key, BOOK_DESCRIPTION)


def published_html_pages() -> list[Path]:
    return [
        page
        for page in sorted(BOOK.rglob("*.html"))
        if page.name not in ("404.html", "print.html", "toc.html")
    ]


def inject_seo_head(page: Path) -> None:
    rel_html = page.relative_to(BOOK).as_posix()
    text = page.read_text(encoding="utf-8")
    canonical = html.escape(canonical_url(rel_html), quote=True)
    desc = html.escape(page_description(rel_html), quote=True)
    text = re.sub(
        r'\s*<meta\s+name="description"\s+content="[^"]*"\s*/?>', "", text, flags=re.I
    )
    text = re.sub(
        r'\s*<link\s+rel="canonical"\s+href="[^"]*"\s*/?>', "", text, flags=re.I
    )
    tags = f'\n        <meta name="description" content="{desc}">\n        <link rel="canonical" href="{canonical}">'
    if "</head>" not in text:
        sys.exit(f"site: {rel_html}: missing </head> tag")
    page.write_text(
        text.replace("</head>", f"{tags}\n    </head>", 1), encoding="utf-8"
    )


def write_sitemap_and_robots(pages: list[Path]) -> None:
    url_lines = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">',
    ]
    for page in pages:
        loc = html.escape(canonical_url(page.relative_to(BOOK).as_posix()), quote=False)
        url_lines.append(f"  <url><loc>{loc}</loc></url>")
    url_lines.append("</urlset>")
    (BOOK / "sitemap.xml").write_text("\n".join(url_lines) + "\n", encoding="utf-8")
    (BOOK / "robots.txt").write_text(
        f"User-agent: *\nAllow: /\n\nSitemap: {SITE_URL}/sitemap.xml\n",
        encoding="utf-8",
    )


def write_llms_files() -> None:
    entries = [entry for entry in summary_entries() if entry[2] != "ru/overview.md"]
    lines = [
        "# skill-issue",
        "",
        f"> {BOOK_DESCRIPTION}",
        "",
        f"Start with the [README]({SITE_URL}/index.md) or follow the [Agent Setup Guide]({SITE_URL}/harness/agents.md). "
        "Every page below is plain markdown.",
    ]
    current = None
    for section, title, path in entries:
        if section != current:
            lines += ["", f"## {section}", ""]
            current = section
        note = DESCRIPTIONS.get(path)
        lines.append(f"- [{title}]({raw_url(path)})" + (f": {note}" if note else ""))
    lines += [
        "",
        "## Optional",
        "",
        f"- [All documentation in one file]({SITE_URL}/llms-full.txt)",
        f"- [Source repository]({REPO_URL})",
        f"- [Releases and checksums]({REPO_URL}/releases)",
        "",
    ]
    (BOOK / "llms.txt").write_text("\n".join(lines), encoding="utf-8")

    parts = [
        "# skill-issue documentation (full text)",
        "",
        f"Source: {SITE_URL}/. Pages follow in reading order.",
    ]
    for _section, _title, path in entries:
        text = rewrite_links(
            (SRC / path).read_text(encoding="utf-8"), to_absolute_link(path)
        )
        parts += ["", "---", "", f"<!-- page: {raw_url(path)} -->", "", text.strip()]
    (BOOK / "llms-full.txt").write_text("\n".join(parts) + "\n", encoding="utf-8")


def finish() -> None:
    seo_pages = published_html_pages()
    for page in seo_pages:
        inject_seo_head(page)
    write_sitemap_and_robots(seo_pages)
    for source in SRC.rglob("*.md"):
        rel = source.relative_to(SRC)
        if rel.name == "SUMMARY.md":
            continue
        dest = BOOK / ("index.md" if rel.as_posix() == "README.md" else rel)
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, dest)
    (BOOK / ".nojekyll").write_text("", encoding="utf-8")
    write_llms_files()


def run_check() -> None:
    check_path = Path(__file__).resolve().parent / "site" / "check.py"
    spec = importlib.util.spec_from_file_location("skill_issue_site_check", check_path)
    if spec is None or spec.loader is None:
        sys.exit(f"site: failed to load {check_path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module.check(BOOK, SITE_URL, LINK, EXTERNAL, published_html_pages())


if __name__ == "__main__":
    commands = {"assemble": assemble, "finish": finish, "check": run_check}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        sys.exit(__doc__)
    commands[sys.argv[1]]()
