<div align="center">

<img src="assets/banner.svg" width="887" alt="skill_issue: Stop blaming the model. It's a skill issue.">

</div>

# skill-issue Documentation

Documentation for **skill-issue** — Continuous Dynamic Skill Activation for AI Coding Agents.

Start from the [README](../README.md) (or the [Russian overview](ru/overview.md)) for positioning,
setup, limitations, and honesty around pre-`v0.1.0` status.

## Repository documentation map

`docs/` follows the [Rule of Four](../AGENTS.md#the-rule-of-four-48) with 8 canonical subdirectories.
All Wave 1 documentation lanes are merged on `release/0.1.0`:

| Directory | Status | Contents |
| --- | --- | --- |
| [`arch/`](arch/overview.md) | Present | System architecture, DDD/Hexagonal boundaries, SQLite WAL+FTS5 schema, and source baseline mapping |
| [`specs/`](specs/index.md) | Present | Domain contracts, `/v1/systemone` wire protocol, MCP/CLI schemas, and formal invariant specifications |
| [`harness/`](harness/matrix.md) | Present | Agent harness integration contracts and compatibility matrix ([`harness/matrix.md`](harness/matrix.md)) |
| [`recipes/`](recipes/) | Present | Binding engineering recipes for anti-slop, testing, formal verification, and releases |
| [`research/`](research/h2-2026-sota.md) | Present | Literature review, prior-art comparisons, and design trade-off analyses |
| [`benchmarks/`](benchmarks/methodology.md) | Present | Evaluation protocol, replay scenarios, metrics definitions, and future measured reports |
| [`assets/`](assets/) | Present | Brand assets: [`banner.svg`](assets/banner.svg) (README/docs banner), [`icon.svg`](assets/icon.svg) (favicon and docs site logo), [`icon.png`](assets/icon.png) (companion UI, VS Code/Cursor, and Orca plugin icon) |
| [`ru/`](ru/) | Present | Russian overview ([`ru/overview.md`](ru/overview.md)) |

## Engineering recipes

| Recipe | Purpose |
| --- | --- |
| [Anti-slop and structural health](recipes/anti-slop.md) | `hookah slop --max-score 0`, `hookah slop --json` findings audit, [supplemental test-source hygiene check](recipes/anti-slop.md#supplemental-test-source-hygiene-check), pinned `polyscan@0.9.0`, Rust safety lints, and Rule of Four |
| [Testing and mutation testing](recipes/testing-and-mutants.md) | Canonical `team-testing` `T1`–`T9` adapted for Rust + plugins, plus cached `cargo-mutants` |
| [Formal verification](recipes/formal-verification.md) | Lean 4 (0 `sorry`, 0 custom axioms), Z3/Z3py, and Specular (TLA+/TLC) prerequisite and traceability matrix |
| [Gitflow and releases](recipes/gitflow-and-release.md) | Branching, Conventional Commits, `git-cliff` semver, multi-platform artifacts, checksums, and `gpt-6.3-astra` release gate |

## Reading order by role

- **New users:** [README](../README.md) → [`harness/matrix.md`](harness/matrix.md) → [`ru/overview.md`](ru/overview.md) (if reading in Russian)
- **Contributors & agents:** [`AGENTS.md`](../AGENTS.md) → [Anti-slop](recipes/anti-slop.md) → [Testing & mutants](recipes/testing-and-mutants.md) → [Formal verification](recipes/formal-verification.md) → [Gitflow & releases](recipes/gitflow-and-release.md)
- **Reviewers & auditors:** [`specs/`](specs/index.md) → [`arch/`](arch/overview.md) → [Formal verification](recipes/formal-verification.md) → [`benchmarks/`](benchmarks/methodology.md)
