# Phase 2 Retrieval Benchmark and Promotion Criteria

**Date:** 2026-12-30
**Offline Stage 1 result** — The combined default passed on the local SQLite WAL/FTS5 fixture. Live SystemOne judging, billed-token accounting and physical weak-CPU certification are separate evaluations.

**Analyzer / Glossary Versions:** `phase2-lexical-v1` / `en-ru-concepts-v1`
**Fixture:** [`fixtures/phase2-en-ru-holdout-v1.json`](fixtures/phase2-en-ru-holdout-v1.json)
**Methodology:** [`methodology.md`](methodology.md)

## 1. Frozen Weak-CPU Target and Preregistered Ceilings

Before evaluating the holdout split, the following target hardware class and per-process resource ceilings were frozen:

| Parameter | Preregistered Limit | Notes |
|---|---|---|
| **Named weakest supported CPU** | 2-vCPU low-power laptop / CI runner class (dual-core x86_64 or arm64 @ 2.0 GHz, 4 GiB RAM) | Single static binary, zero external runtime weights, zero network calls (local measurement below ran on macOS arm64; physical 2-vCPU hardware certification remains a separate hardware gate) |
| **Cold per-process Stage 1 p95 latency (158 winners)** | `<= 80 ms` | Fresh sequential `skill-issue skills lookup --offline --json` process: startup + SQLite open + FTS5 vocab scan + Aho-Corasick build |
| **Cold per-process Stage 1 p95 latency (1,000 winners)** | `<= 150 ms` | Fresh sequential CLI process over 1,000 indexed winners |
| **Peak fresh-process RSS** | `<= 64 MiB` | Measured per fresh OS process via `/usr/bin/time -l` (`maximum resident set size`) |
| **RU/EN Recall@5 gap gate** | `<= 0.50 * baseline_gap` | Required for shared default promotion |
| **EN Recall@5 regression gate** | `delta >= -0.01` | Zero English recall degradation tolerance beyond 1 pp |
| **Offline cutoff survival (`Recall@M`, grounded 32 pairs & baseline-positive retention)** | `>= 0.98` | At online shortlist cap `M = 64` (full-catalog live SystemOne judge-positive `Recall@M` is a separate online gate) |
| **Displaced lexical winners (EN & RU)** | `0` | Scoped `(scope_root_id, skill_id)` baseline top-`K` membership must never be evicted by additive concepts |
| **False admission spike (hard negatives & no-skill)** | `<= baseline` | Any spike blocks default promotion |

## 2. Independent Paired EN/RU Holdout Split

The checked-in holdout fixture [`fixtures/phase2-en-ru-holdout-v1.json`](fixtures/phase2-en-ru-holdout-v1.json) excludes the Arena drafting UI-motion example from both the fixture and the concept lexicon:

- **Catalog:** 36 distinct domain skills (SQL migrations, rollbacks, spreadsheets, Word/PDF docs, C++, C#, Kubernetes, Docker, CI, testing, UI motion, responsive frontend, WCAG accessibility, forensics, PCAP, reverse engineering, Git/review, hexagonal DDD, formal verification, profiling, Bayesian stats, portfolio allocation, household budgeting, DCF valuation, macro scenarios, Rust, Python, TypeScript, web research, mobile emulators, CLI flags `--apply`/`--json`, `t3.json`, `SQLite`, `noul`, `team-coder`, plus a prose `"apply"` distractor) padded with neutral distractors to `64`, `65`, `158`, and `1,000` eligible visible winners.
- **Queries (154 ranked calls per arm, plus 68 baseline cutoff captures = 992 total ranked calls across 6 arms):**
  - **34 paired EN/RU positive cases (68 positive turns):** 32 task-family grounded cases (covering protected literals, inflected Russian, mixed RU/EN jargon, contextual `table` SQL vs spreadsheet disambiguation, and multi-skill complements) plus **2 colloquial paraphrase residual cases** (`H33-colloquial-paraphrase-residual`, `H34-colloquial-ui-residual`) with zero shared literals, stems, or reviewed concepts.
  - **8 hard negatives:** Russian/English substring traps (`protest`, `attestation`, `context`, `legitimate`, `digital`, `decision`, `builder`), bare ambiguous Russian `table` without SQL or Excel cues, and explicit EN/RU negated-motion cues.
  - **10 no-skill turns:** 5 English and 5 Russian casual acknowledgments, greetings, and unrelated questions.
- **Note on provenance:** `H03`/`H04` and `N01`/`N02` share task-family patterns with adapter unit tests; a separately frozen external holdout split should be preserved for any future Phase 3 evaluation without tuning on these probes.

## 3. Observed Production-Adapter Ablation Results (158 Eligible Winners)

The six arms used the same global-only SQLite v7 catalog and the production `skills_fts` adapter. The debug test binary ran the paired benchmark sequentially. The 992 calls include pull searches at limit five, online searches at `M = 64` and baseline captures. Warm p95 covers the 68 paired pull searches per arm. Recall@5 covers all 34 pairs. Recall@M reports all 34 pairs and the grounded subset of 32 in parentheses.

| Arm | EN R@5 | RU R@5 | RU/EN gap | EN R@M (grounded) | RU R@M (grounded) | Baseline retained EN / RU | Hard negatives (8) | No-skill (10) | Excluded EN / RU | Displaced EN / RU | Warm p95 (ms) | Offline Stage 1 verdict |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `baseline` | 0.9412 | 0.2353 | 0.7059 | 0.9412 (1.0000) | 0.2353 (0.2500) | 1.0000 / 1.0000 | 0.1250 | 0.2000 | 10 / 1 | 0 / 0 | 5.739 | Comparator |
| `+protected_literals` | 0.9412 | 0.2941 | 0.6471 | 0.9412 (1.0000) | 0.2941 (0.3125) | 1.0000 / 1.0000 | 0.1250 | 0.2000 | 10 / 1 | 0 / 0 | 6.339 | Below grounded RU cutoff and gap target |
| `+morphology` | 0.9412 | 0.2353 | 0.7059 | 0.9412 (1.0000) | 0.2353 (0.2500) | 1.0000 / 1.0000 | 0.1250 | 0.3000 | 10 / 1 | 0 / 0 | 6.070 | Below cutoff, higher no-skill FAR |
| `+aho_corasick_concepts` | 0.9412 | 0.8824 | 0.0588 | 0.9412 (1.0000) | 0.8824 (0.9375) | 1.0000 / 1.0000 | 0.0000 | 0.2000 | 10 / 1 | 0 / 0 | 6.504 | **FAIL** grounded RU Recall@M `0.9375 < 0.98` |
| **`promoted_default`** | **0.9412** | **0.9412** | **0.0000** | **0.9412 (1.0000)** | **0.9412 (1.0000)** | 1.0000 / 1.0000 | 0.0000 | 0.2000 | 10 / 1 | 0 / 0 | 5.997 | **PASS** literals and concepts, morphology off |
| `combined_all` | 0.9412 | 0.9412 | 0.0000 | 0.9412 (1.0000) | 0.9412 (1.0000) | 1.0000 / 1.0000 | 0.0000 | 0.3000 | 10 / 1 | 0 / 0 | 6.762 | **FAIL** higher no-skill FAR |

Excluded counts are queries with at least one soft-excluded sibling at the online cutoff. Displacement counts missing baseline `(scope_root_id, skill_id)` keys over the same paired queries. These results apply to the global 158-winner catalog.

## 4. Cold-Process Sequential CLI Latency and Peak RSS

The following earlier macOS arm64 measurements predate the final retrieval fixes. Each catalog was queried by 20 fresh release CLI processes (10 EN and 10 RU) using `target/release/skill-issue skills lookup "<query>" --offline --json` under `/usr/bin/time -l`. The current warm rerun above does not remeasure cold latency or RSS.

| Prepared Catalog Size | Independent Cold Processes (`N`) | Gold Hit Rate | Cold Min (ms) | Cold p50 (ms) | Cold p95 (ms) | Cold Max (ms) | Peak Process RSS | Ceiling Check (macOS arm64) |
|---:|---:|---:|---:|---:|---:|---:|---:|---|
| **`158` winners** | `20` | `20 / 20` | `18.77` | `19.49` | **`20.41`** | `22.38` | `13,598,720` B (`12.97 MiB`) | Within `<= 80 ms` & `<= 64 MiB` |
| **`1,000` winners** | `20` | `20 / 20` | `23.97` | `25.30` | **`25.75`** | `38.61` | `15,089,664` B (`14.39 MiB`) | Within `<= 150 ms` & `<= 64 MiB` |

### Warm scale probes and session controls

The scale fixture shadows global `sql-migrations` with the visible `project:/proj` override and includes a foreign root and a blank-description pull-only skill. Each cap column shows the online result count. The project winner appeared and the shadowed global winner stayed absent at every cap. Total time includes all four online cap queries and both blank-description checks.

| Online eligible | Pull eligible | K = 1 | K = 16 | K = 64 | K = 128 | Blank description in pull / online | Warm total (ms) |
|---:|---:|---:|---:|---:|---:|---|---:|
| 64 | 65 | 64 | 64 | 64 | 64 | yes / no | 22.098 |
| 65 | 66 | 1 | 4 | 4 | 4 | yes / no | 22.524 |
| 158 | 159 | 1 | 4 | 4 | 4 | yes / no | 27.897 |
| 1,000 | 1,001 | 1 | 4 | 4 | 4 | yes / no | 88.122 |

A separate session-control test muted global `sql-migrations` on the global-only 158-winner fixture. The muted skill stayed absent from online and pull results. The scale probes did not measure session mute or paired baseline displacement.

## 5. Promotion decision and residual misses

1. **Combined default** (`protected_literals = true`, `aho_corasick_concepts = true`, `morphology = false`)
   - Standalone concepts missed the grounded Russian `C++` and `C#` cases (H08 and H09). Protected literals recovered both, raising grounded RU Recall@M from 30/32 to 32/32.
   - The combined default closed the RU/EN Recall@5 gap, preserved all observed baseline keys on both sides of the paired fixture and reduced hard-negative false admissions from 1/8 to 0/8. Separately, saturated SQLite regressions verify that translated error queries retain both surface winners and a project-scoped concept-only candidate cannot displace a lexical winner.
2. **Opt-in morphology** — Snowball stemming alone left the RU/EN gap unchanged and increased no-skill false admissions from 2/10 to 3/10. For example, `ready` and `readiness` share the stem `readi`.
3. **Residual misses** — H33 and H34 use colloquial paraphrases outside the reviewed concepts. The promoted default missed both cases in both languages. Its Recall@M was 32/34 overall (0.9412) and 32/32 on grounded pairs (1.0000).
