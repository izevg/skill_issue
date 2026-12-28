# Evaluation and Benchmark Methodology

**Date:** 2026-12-28
**Sources:** *SR-Agents / SRA-Bench* (`arXiv:2604.24594`), *SkillsBench* (`arXiv:2602.12670v1` / `v4`), *Demystifying Agent Skills* (`arXiv:2608.14036v1`), *Agent Skill Evolution* (`arXiv:2610.04832v1`), and *Beyond Outcome Rewards* v2 (`arXiv:2609.38850v2`, Gao et al.).

> **Core rule:** Never treat retrieval Hit@1 or reduced catalog size as proof of real savings or better task outcomes. Every claim requires reconciled provider-measured end-to-end token accounting, decomposed stage metrics, and independent task-acceptance gates across repeated runs.

---

## 1. Experimental Arms (Controlled Comparison)

Compare all arms under identical pinned inputs (main model, harness version, system prompt, starting commit, canonical `~/.agents` snapshot, task budget, and mandatory `SYSTEMONE_MODEL_URL` / `SYSTEMONE_MODEL_PIN` with verified served revisions):

| Arm | Description | Native Leaf Discovery | Purpose |
|---|---|---|---|
| **`E0` — Native baseline** | Harness default with all leaf skills exposed via native metadata catalog | Enabled | Baseline for reconciled total tokens, false loads, and task success |
| **`E1` — Clean-room baseline** | Clean-room behavioral anchor ([`docs/arch/baseline-scoring.md`](../arch/baseline-scoring.md)): pre-filter already-loaded skills with zero-call `NO_SKILL_NEEDED`, configurable thresholds defaulting to `0.65/0.35/3/3`, `noul`→`choice` fallback, `transport`-only breaker, description-only judging | Opt-out/minimal bootstrap* | Behavioral equivalence anchor |
| **`E2..E5` & `E1+B..D`** | Adjacent incremental arms and standalone `E1+delta` arms with baseline-compatible inputs (see `docs/research/algorithmic-deltas.md` §6) | Opt-out/minimal bootstrap* | Causal attribution without confounding |

\* *Honesty rule:* If a test harness still exposes all leaf skills natively during `E1`–`E5`, report that explicitly; do **not** claim full static-catalog token savings until native leaf exposure is disabled or restricted to bootstrap-only.

---

## 2. Decomposed Evaluation Stages (SRA-Bench Alignment)

Following *SR-Agents / SRA-Bench* (`arXiv:2604.24594`) and *Demystifying Agent Skills* (`arXiv:2608.14036v1`), measure four layers separately so upstream retrieval wins cannot hide downstream incorporation or compliance failures:

1. **Offline Retrieval & Pre-Filter (`retrieval`):** Did the shortlist recover the gold skill set without inflating scorer tokens or evicting eligible active anchors?
2. **Scoring & Calibration (`scoring`):** Did `/v1/systemone` assign calibrated per-pair probabilities, discriminate gold from distractors, and abstain on no-skill turns?
3. **Incorporation & Session Policy (`policy` + `delivery`):** Did the hook recommend compactly without duplicates, did the agent request and successfully load the skill (`recommended → load_requested → delivered`), and did state survive retries and compaction?
4. **End-Task Execution (`outcome`):** Did execution logs show the delivered skill was actually used/followed, did independent acceptance tests pass, and at what total cost?

---

## 3. Complete Metric Specification

### 3.1 Reconciled End-to-End Token & Cost Accounting (No Double-Counting)

Reconcile **two exact accounting views** from provider billing/usage receipts covering **all** attempts (pass, fail, tool error, and retry):

1. **Authoritative Provider Totals (Billing Identity):**
   $$T_{\text{billed\_total}} = T_{\text{agent\_input\_uncached}} + T_{\text{agent\_input\_cached}} + T_{\text{agent\_output}} + T_{\text{scorer\_input}} + T_{\text{scorer\_output}}$$
   $$C_{\text{per\_accepted\_task}} = \frac{\sum_{\text{all attempts (pass, fail, retry)}} \left( C_{\text{agent}} + C_{\text{scorer}} \right)}{\text{count}(\text{accepted tasks})}$$
   If 0 tasks are accepted in an arm, report `undefined` with raw numerator spend (never `0` or infinity without raw spend).

2. **Disjoint Agent-Input Attribution (Diagnostic Breakdown):**
   Every billed agent input token is assigned to **exactly one** mutually exclusive bucket (sum must equal $T_{\text{agent\_input\_uncached}} + T_{\text{agent\_input\_cached}}$ within tokenizer rounding tolerance `<= 1%`):

| Disjoint Bucket | Definition |
|---|---|
| `B_static_catalog` | Native skill names/descriptions + bootstrap and tool schemas |
| `B_recommendations` | Compact hook `additionalContext` / `injectSteps` payloads emitted by `skill-issue` |
| `B_tool_wrappers` | MCP/CLI `lookup`, `load`, `read_resource`, `status` request args and response envelopes (excluding body/ref content) |
| `B_loaded_bodies` | Full `SKILL.md` bodies delivered into model context |
| `B_loaded_refs` | Companion files (`references/`, `scripts/`, `assets/`) returned via `read_resource` |
| `B_conversation_and_other` | System prompt, user prompts, assistant history, repo files, and non-skill tool outputs |

3. **Retry / Failure Slice (Cross-Cutting Tag, Not Added to Sum):**
   Tag tokens and USD spent during failed loads, duplicate hook events, and retry attempts as a **separate diagnostic slice** (`S_retries` subset of $T_{\text{billed\_total}}$). Never sum `S_retries` on top of $T_{\text{billed\_total}}$ or `B_*`.

**Scorer pricing provenance (quote date: 2026-12-28):** TypeSafe `jev-1.14` is quoted at `$0.042/1M` input tokens (`$0` output). For `jev-1.16`, record **both** the `$0.042/1M` provider list price **and** the `$0.021/1M` OpenRouter promotional quote (50% off list price as of 2026-12-28, `$0` output; platform processing fees separate). Report dollar savings under **both** list price and promotional quote so temporary discounts never distort benchmark conclusions.

### 3.2 Routing, Incorporation & Calibration Metrics

Scored unit for all binary probability metrics (`Brier`, `Log Loss`, `ECE`, `AUROC`): every **valid `(turn_id, skill_id)` pair** with binary gold relevance label $y_i \in \{0, 1\}$ and predicted score $s_i \in [0, 1]$ (`s_i = p_i` for `noul`; `s_i = r_i` for `choice`, defined in [parity protocol §5](parity-protocol.md#5-score-validation-partition-and-promotion-metrics)).

| Metric | Exact Definition | Category / Source |
|---|---|---|
| **Gold-Set Recall@K** ($K \in \{1,3,5,M\}$) | Mean over turns with non-empty gold set $G_t$ of `count(S_K intersect G_t) / count(G_t)` | Retrieval / ranking |
| **Hit@K (Any-Hit)** | Fraction of turns with non-empty $G_t$ where `count(S_K intersect G_t) >= 1` | Retrieval (distinct from Recall@K) |
| **Complete Coverage@K** | Fraction of turns with non-empty $G_t$ where $G_t \subseteq S_K$ | Multi-skill completeness (*Skill++* `FC@K`) |
| **Precision@K** | Mean over turns with non-empty $S_K$ of `count(S_K intersect G_t) / count(S_K)` | Over-injection control |
| **MRR / nDCG@5** | Mean Reciprocal Rank; nDCG with graded relevance (0=irrelevant, 1=optional, 2=required) | Graded ranking quality |
| **Delivery / Load Precision** | Fraction of confirmed `delivered` skill loads during a turn that belong to $G_t$ | Incorporation stage |
| **Actual-Use Precision** | Fraction of loaded skills with **execution evidence** (referenced command, path, flag, or rule step observed in trajectory/diff) that belong to $G_t$ | End-task stage (*Demystifying Agent Skills* gap) |
| **False Activation Rate (FAR)** | `FP / (FP + TN)` on no-skill / small-talk / out-of-scope turns | Regression guard (*SkillsBench* risk) |
| **Abstention F1** | Harmonic mean of precision and recall on the negative class ("no skill needed") | Class-imbalance-safe abstention |
| **RU/EN Cross-Lingual Gap** | `Recall@5_EN - Recall@5_RU` on paired translated queries over the same English catalog | Cross-lingual quality |
| **Brier Score & Log Loss** | On valid `(turn_id, skill_id)` pairs: Brier $= \frac{1}{N}\sum(s_i - y_i)^2$; LogLoss $= -\frac{1}{N}\sum[y_i \ln s_i + (1-y_i)\ln(1-s_i)]$ (clipped to $[10^{-7}, 1-10^{-7}]$) | **Proper scoring rules** (*Beyond Outcome Rewards* v2, `arXiv:2609.38850v2`) |
| **Pairwise Calibration ECE (10-bin)** | Partition `[0, 1]` into 10 half-open bins `[0.0,0.1), [0.1,0.2), ..., [0.8,0.9)` plus closed final bin `[0.9, 1.0]` so both `0.0` and `1.0` are covered. On the **same valid `(turn_id, skill_id)` pairs** as Brier/LogLoss: $\text{ECE} = \sum_{b=1}^{10} \frac{n_b}{N} \cdot \text{abs}(\bar{y}_b - \bar{s}_b)$, where $\bar{y}_b$ is mean binary gold relevance and $\bar{s}_b$ is mean predicted score in bin $b$. An empty bin contributes exactly $0$ to the weighted sum. ECE is undefined when $N=0$. *(Report top-label multiclass ECE separately as `top_label_ece` if desired — never substitute it for pairwise ECE.)* | **Calibration diagnostic** (not a proper scoring rule) |
| **AUROC & AURC** | Area under ROC curve; Area under Risk-Coverage curve across abstention thresholds | **Discrimination / selective-prediction metrics** |

Always compute Brier, Log Loss, ECE, and AUROC **separately** for `noul` and `choice` (using $s_i = r_i$ for `choice`), never pooled across incompatible probability geometries.

### 3.3 Session & Lifecycle Metrics

| Metric | Definition | Target Direction |
|---|---|---|
| **Duplicate recommendation rate** | Duplicate pushes per `(session_id, skill_id, version_hash, context_gen)` after confirmed delivery or duplicate event | `0` |
| **Unacted repeat rate** | Re-recommendations of an already-`recommended` (unloaded) skill without user request, score jump, or cooldown expiry | Minimize |
| **Delivery confirmation rate** | Share of `load_requested` events verified as `delivered` with matching `version_hash` | `100%` on healthy paths |
| **Drift detection latency** | User turns between substantive topic switch and recommending the new gold skill | `<= 1` turn |
| **Stale retention rate** | Turns where a superseded skill remains actively recommended after topic drift or `version_hash` change | Minimize |
| **Compaction recovery rate** | Share of compaction/resume/fork events preserving accurate state (`unknown` / `stale`) without silent loss or blind duplication | `100%` |
| **Churn / thrashing index** | Transitions between active and inactive per skill across consecutive turns on stable topics | Minimize |

### 3.4 Performance, Reliability & End-Task Quality Metrics

- **Cold / warm latency (p50, p95, max):** hook overhead (start to JSON stdout), SQLite WAL+FTS5 lookup, `/v1/systemone` RTT, `load` latency.
- **Index metrics:** SQLite DB & WAL size (bytes), cold build time, incremental refresh time, parser diagnostic count.
- **Provider efficiency:** scorer HTTP calls/turn, candidates/call, cache hit rate, zero-call `NO_SKILL_NEEDED` rate.
- **End-task quality (Hookah §4):** accepted task rate (independent tests), false completion rate, missed regressions, skill utility delta (stratified by domain), fix iterations, wall-clock seconds.

---

## 4. Anti-Leakage, Holdout Sizing, and Statistical Rigor

1. **Minimum corpus sizing (no underpowered 30%-of-120 holdouts):**
   - For endpoint parity promotion, require **at least 120 valid paired locked `holdout` turns *per promoted primitive*** (`>= 120` `holdout` for `noul`, `>= 120` `holdout` for `choice`), **plus separate `val` data** (recommended `>= 80` turns per primitive) and separate `dev` data (recommended `>= 200` turns per primitive). That means a full single-primitive 50/20/30 corpus requires **at least 400 total labeled turns** (`200 dev / 80 val / 120 holdout`).
2. **Three-way immutable split:**
   - `dev`: engineering, debugging, inspecting failure modes.
   - `val`: threshold and probability-calibrator fitting (e.g., Platt/temperature scaling, `tau_enter`, `tau_exit`, `tau_none_max`, `lambda_tok`).
   - `holdout`: locked read-only evaluation set. **Once a `holdout` result informs any change or retuning, that holdout is burned for promotion**; re-evaluation requires a **fresh preregistered holdout**.
3. **Project & author stratification:** Split by repository/task family and skill cluster so near-duplicate skills do not leak across `dev` and `holdout`.
4. **Repeated independent runs:** For live agentic benchmarks, execute **`N >= 5` paired clean-worktree trials** per task/arm (minimum `3` only for exploratory pilots). Report **median, IQR, and paired bootstrap 95% confidence intervals** (10,000 resamples; never best-of-N).
5. **Prompt-cache & reproducibility bundle:** Separate cached vs uncached agent input tokens; archive git SHA, binary version, harness version, main model pin, `SYSTEMONE_MODEL_PIN`, resolved served revision proof, pricing quote date, skill corpus SHA-256 manifest, raw JSONL logs, and exact command line.
6. **Negative results policy:** Publish results even when an extension fails to beat its comparator or raises total cost/latency.
