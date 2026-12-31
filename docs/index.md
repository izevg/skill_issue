<div align="center">

<img src="assets/banner.svg" width="887" alt="skill_issue: Stop blaming the model. It's a skill issue.">

</div>

# skill-issue Documentation

Documentation for **skill-issue**: continuous dynamic skill activation for AI coding agents.

Browse the published [Documentation Site](https://izevg.github.io/skill_issue/), or start from the [README](../README.md) (or the [Russian overview](ru/overview.md)) for installation, quick start, shipped `v0.1.0` capabilities, honest applicability trade-offs, and measured offline Stage 1 benchmark results.

<div align="center">

<img src="assets/demo.gif" width="960" alt="Live skill-issue run: SessionStart token, UserPromptSubmit recommendation, unbound MCP load_skill delivery confirmation over loopback SSE, topic shift with duplicate suppression, and Governance health">

</div>

## Repository documentation map

`docs/` follows the [Rule of Four](../AGENTS.md#the-rule-of-four-48) with 8 canonical subdirectories:

| Directory | Key Entry Points | Contents |
| --- | --- | --- |
| [`arch/`](arch/overview.md) | [Overview](arch/overview.md), [Storage & Cache](arch/storage-and-cache.md), [SystemOne Protocol](arch/systemone-protocol.md), [Baseline Scoring](arch/baseline-scoring.md) | System architecture, DDD/Hexagonal boundaries, SQLite WAL+FTS5 schema, and baseline scoring anchor |
| [`specs/`](specs/index.md) | [Specs Index](specs/index.md), [MCP & CLI](specs/interfaces/mcp-and-cli.md), [Companion UI](specs/interfaces/companion-ui-protocol.md), [Library Governance](specs/core/skill-library-governance.md) | Domain contracts, `/v1/systemone` wire protocol, session state machine, governance, and MCP/CLI/UI schemas |
| [`harness/`](harness/matrix.md) | [Harness Matrix](harness/matrix.md), [Agent Setup](harness/agents.md), [Protocol](harness/protocol.md), [Orca Plugin](harness/plugins/orca.md) | Integration contracts, compatibility matrix for all 11 harnesses and 3 companion integrations, and uninstall guide |
| [`benchmarks/`](benchmarks/phase2-retrieval-benchmark.md) | [Phase 2 Retrieval Benchmark](benchmarks/phase2-retrieval-benchmark.md), [Methodology](benchmarks/methodology.md), [Replay Scenarios](benchmarks/replay-scenarios.md), [Parity Protocol](benchmarks/parity-protocol.md) | Measured offline Stage 1 EN/RU retrieval benchmark, cold CLI latency/RSS, and evaluation protocol |
| [`recipes/`](recipes/) | [Formal Verification](recipes/formal-verification.md), [Anti-Slop](recipes/anti-slop.md), [Testing & Mutants](recipes/testing-and-mutants.md), [Gitflow & Releases](recipes/gitflow-and-release.md) | Binding engineering recipes for formal proofs, anti-slop, testing, sharded mutation testing, and releases |
| [`research/`](research/h2-2026-sota.md) | [H2 2026 SOTA](research/h2-2026-sota.md), [External Systems Audit](research/external-systems-audit.md), [Algorithmic Deltas](research/algorithmic-deltas.md) | Literature review, prior-art comparisons, and algorithmic design trade-offs |
| [`assets/`](assets/) | [`banner.svg`](assets/banner.svg), [`demo.gif`](assets/demo.gif), [`icon.svg`](assets/icon.svg), [`icon.png`](assets/icon.png) | Brand and demo assets for README, mdBook docs site, companion UI, VS Code/Cursor, and Orca plugin |
| [`ru/`](ru/) | [Обзор на русском](ru/overview.md) | Russian overview |

## Engineering recipes

| Recipe | Purpose |
| --- | --- |
| [Anti-slop and structural health](recipes/anti-slop.md) | `hookah slop --max-score 0`, `hookah slop --json` findings audit, [supplemental test-source hygiene check](recipes/anti-slop.md#supplemental-test-source-hygiene-check), pinned `polyscan@0.9.0`, Rust safety lints, and Rule of Four |
| [Testing and mutation testing](recipes/testing-and-mutants.md) | Canonical `team-testing` `T1`-`T9` adapted for Rust + plugins, plus cached and sharded `cargo-mutants` |
| [Formal verification](recipes/formal-verification.md) | Lean 4 (`61` theorems, `0` `sorry`, `0` custom axioms), Z3/Z3py, and Specular (TLA+/TLC) prerequisite and traceability matrix |
| [Gitflow and releases](recipes/gitflow-and-release.md) | Branching, Conventional Commits, `git-cliff` semver, multi-platform artifacts, checksums, and `gpt-6.3-astra` release gate |

## Reading order by role

- **New users:** [README](../README.md) -> [`harness/matrix.md`](harness/matrix.md) -> [`harness/agents.md`](harness/agents.md) (or [`ru/overview.md`](ru/overview.md) in Russian)
- **Contributors & agents:** [`AGENTS.md`](../AGENTS.md) -> [Anti-slop](recipes/anti-slop.md) -> [Testing & mutants](recipes/testing-and-mutants.md) -> [Formal verification](recipes/formal-verification.md) -> [Gitflow & releases](recipes/gitflow-and-release.md)
- **Reviewers & auditors:** [`specs/index.md`](specs/index.md) -> [`arch/overview.md`](arch/overview.md) -> [Formal verification](recipes/formal-verification.md) -> [`benchmarks/phase2-retrieval-benchmark.md`](benchmarks/phase2-retrieval-benchmark.md)
