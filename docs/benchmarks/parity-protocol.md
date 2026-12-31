# Endpoint Parity Protocol: `skill-issue eval parity`

**Date:** 2026-12-28
**Purpose:** Rigorously compare two `POST /v1/systemone` discriminative-judge endpoints on identical inputs before switching providers, calibrating fallback thresholds, or accepting self-hosted deployments.

---

## 1. Mandatory Configuration, Served-Revision Verification & Proxy Boundary

`skill-issue` requires **explicit, non-floating** scorer configuration at runtime—no implicit default hosts or unpinned aliases:

| Variable | Requirement | Purpose |
|---|---|---|
| `SYSTEMONE_MODEL_URL` | **Mandatory** | Base URL exposing `POST /v1/systemone` |
| `SYSTEMONE_MODEL_PIN` | **Mandatory** | Exact pinned snapshot (e.g., `jev-1.14`, `jev-1.16`, `plumb-4b-v1.4.2.1`); floating aliases (`latest`, `default`, `auto`, `*-latest`) are **rejected** before sending requests |
| `SYSTEMONE_API_KEY` | Optional (per endpoint auth) | Bearer token from environment, never logged or written to reports |

### Served-revision attestation

Freeze the attestation profile for each arm before warm-up. The profile names the authoritative issuer, its authenticated verification channel and the exact pin-to-revision map. For the OpenRouter proxy arm, the authority is the upstream provider's inference record for the OpenRouter request ID. For the Colab arm, it is the inference runtime's record of the loaded immutable model build for that request. A deployment that exposes no such evidence fails parity.

1. The client generates a unique challenge per request, sends it in `X-SystemOne-Attestation-Challenge` and records the logical arm, challenge and native request bytes. The scorer supplies `X-SystemOne-Upstream-Request-Id` and `X-SystemOne-Attestation-Ref` in response headers. Fetch the referenced record directly from the preregistered issuer over its configured authenticated channel, with hostname and certificate validation and no redirects. Verify issuer identity against the frozen profile. The scoring proxy's response cannot serve as that channel. These headers are a parity deployment requirement.
2. Through that channel verify a single inference record matching the arm, challenge, upstream request ID, SHA-256 of the exact native request bytes and SHA-256 of the exact returned score-response bytes (the scorer's UTF-8 JSON body, with the attestation reference outside the body). Reject a reused challenge, missing or ambiguous record, mismatch or unverified issuer. Accept `resolved_revision` only from that record, and require equality to the immutable pin or to its single entry in the preregistered, versioned revision map. A body `model`, forwarded header or unauthenticated digest is insufficient even when it equals the pin.
3. Require attestation on every successfully scored call, including each chunk in each arm. An unattested or mismatched scored call yields `REJECT_UNSAFE`. A failed exchange that produces no scores goes into the failure rates in §5. In smoke mode the trusted-issuer interface is stubbed using each arm's `revision_attestation`. Join its issuer and `upstream_request_id` to the current case and arm, and require its `resolved_revision` to equal `served_revision` and the allowed revision. P14, P15 and P19 cover missing revision, mismatch and exact echo without evidence.

### Proxy Boundary & Pricing Provenance (Quote Date: 2026-12-28)
`skill-issue` contains **only** the single `POST /v1/systemone` client. OpenRouter API translation and header adaptation live **strictly inside the external `/v1/systemone` proxy**. `eval parity` instantiates two instances of that same client:
- **Endpoint A (`openrouter-proxy`):** External proxy fronting a pinned OpenRouter snapshot — e.g., [jev-1.14](https://openrouter.ai/typesafe/jev-1.14) (`$0.042/1M` input, `$0` output) or [jev-1.16](https://openrouter.ai/typesafe/jev-1.16) (**provider list price `$0.042/1M` input**, **OpenRouter promotional quote `$0.021/1M` (50% off list) as of 2026-12-28**, `$0` output; OpenRouter platform fees separate). Report cost under both list and promotional rates.
- **Endpoint B (`colab-plumb`):** Colab-hosted Plumb server exposing `POST /v1/systemone` (note: offline GPU JevBench v1.4.2.1 score in [RELEASE-v1.4.2.1.md](https://github.com/fstandhartinger/jevbench/blob/main/docs/RELEASE-v1.4.2.1.md) is **not** live parity evidence).

> **Security rule:** Never commit API keys, bearer tokens, or private proxy hostnames into fixtures or reports.

---

## 2. Dataset Separation: Offline Smoke Corpus vs Live Holdout Sizing

| Corpus | Location | Minimum Valid Size | Purpose |
|---|---|---|---|
| **Offline smoke parity corpus** | [parity-smoke-v1.jsonl](fixtures/parity-smoke-v1.jsonl) (schema: [parity-case.schema.json](schemas/parity-case.schema.json)) | Compact deterministic fixtures (`R17`/`R18`, ties, constant vector, single-candidate, omitted vs `null`, missing/mismatched revision, permutations, gate-precedence cases) | Offline contract test of parity runner math, invalid-response handling, and decision gates — **zero network calls** |
| **Live parity evaluation dataset** | External locked bundle (`$SKILL_ISSUE_PARITY_LIVE_CORPUS`) | **`>= 120` valid paired `holdout` turns *per promoted primitive*** (`>= 120` `holdout` for `noul`, `>= 120` `holdout` for `choice`), **plus separate `val` data** (`>= 80`/primitive) and `dev` (`>= 200`/primitive) — i.e., **≥ 400 total labeled turns per primitive** under a 50/20/30 split | Statistical endpoint parity promotion and validation-only calibration/threshold fitting |

Do **not** treat 120 total turns split 50/20/30 (`36` holdout turns) as meeting the `>= 120` holdout requirement. After any retuning informed by a holdout result, re-test on a **fresh preregistered holdout**.

---

## 3. CLI Contract (`skill-issue eval parity`)

Both examples include **explicit mandatory cost flags** (either `--max-cost-usd-per-1k <float>` or `--cost-report-only`). The live example also requires the [invocation budget below](#live-invocation-budget).

```bash
# 1. Offline smoke verification (no network)
skill-issue eval parity \
  --fixtures docs/benchmarks/fixtures/parity-smoke-v1.jsonl \
  --offline-stub \
  --cost-report-only \
  --out artifacts/parity/smoke-report.json

# 2. Live A/B comparison (two instances of the same POST /v1/systemone client)
skill-issue eval parity \
  --fixtures "$SKILL_ISSUE_PARITY_LIVE_CORPUS" \
  --revision-map "$SKILL_ISSUE_REVISION_MAP" \
  --endpoint-a "name=openrouter-proxy,url=$SYSTEMONE_MODEL_URL_A,pin=$SYSTEMONE_MODEL_PIN_A,key_env=SYSTEMONE_API_KEY_A" \
  --endpoint-b "name=colab-plumb,url=$SYSTEMONE_MODEL_URL_B,pin=$SYSTEMONE_MODEL_PIN_B,key_env=SYSTEMONE_API_KEY_B" \
  --modes noul,choice \
  --thresholds-a required=0.65,optional=0.35,none_max=0.70 \
  --thresholds-b required=0.65,optional=0.35,none_max=0.70 \
  --max-cost-usd-per-1k 0.50 \
  --out artifacts/parity/live-report.json
```

### Live invocation budget

Before starting a locked live run, set `[scorer.invocation]` in the central
`~/.config/skill-issue/config.toml` so the effective caps cover the planned POSTs. Set
`max_posts_per_session` to at least the run total across both arms, including warm-ups. Set
`max_posts_per_minute` high enough for each endpoint's peak rolling 60-second demand, including
any existing debits still in that window. The global config accepts `"unlimited"` for either
cap. Any tighter project limits still apply, and `max_posts_per_turn` must cover each planned case.

For 120 paired holdout turns, two arms, two primitives and one POST per arm and primitive on each
turn, the holdout alone needs 480 POSTs. Five single-POST warm-ups per endpoint bring the run to
490 POSTs, 245 per endpoint if the arms use distinct endpoints. A run that sends them all in one
rolling minute needs room for all 245 at each endpoint in that window, plus any other debits. Add
POSTs for any additional locked splits, multi-chunk cases, or multi-POST warm-ups.

`skill-issue eval parity` computes the minimum from the locked dataset's request plan and warm-ups
before sending any POST. It checks the run total, each case, and each endpoint's rolling demand
under the planned schedule. If the schedule has no guaranteed spacing, preflight budgets all
planned POSTs for that endpoint in one window. Every send still goes through the
[shared admission gate](../arch/systemone-protocol.md#physical-per-post-debit-admission-cache-lookup-order-and-http-429-backoff).
An insufficient effective budget at preflight or any invocation cap refusal mid-run terminates
the run with `SCORER_UNAVAILABLE` (reason `invocation_budget`, exit `7`). Report cap refusals
separately from upstream failures and emit no parity verdict from that run.

---

## 4. Canonical request bytes and native payload

Emit UTF-8 JSON with `ensure_ascii=False`, separators `(",", ":")`, no BOM, no final newline and no Unicode normalization. Keep all strings exactly as supplied. Reject duplicate object keys. Rebuild objects in the following order before serializing.

| Object | Canonical member order |
|---|---|
| Request with pin | `model`, `state`, `questions` |
| Request without pin | `state`, `questions` |
| `questions` | Question keys in request emission order. For `noul`, this is candidate order. For `choice`, it is group order. |
| `noul` question | `type`, `instructions`, `scope` |
| `choice` question | `type`, `instructions`, `options` |
| Option | `key`, `text` |
| Semantic input | `state`, `instructions`, `candidates` |
| Semantic candidate | `skill_id`, `description` |

The option array preserves requested order and ends in exactly one `__none__`. `input_content_sha256` hashes the canonical request without `model`. The fixture field `wire_request_body` holds the canonical preimage with the pin and `wire_payload_sha256` hashes that preimage. The two same-primitive arms must have identical canonical content bytes. Calculate a separate native-body digest over the transmitted bytes for live attestation.

Render native `POST /v1/systemone` JSON by keeping wrapper and question order, then mapping as follows. Serialize the rendered body with the same compact UTF-8 encoding. The client checks round-trip reconstruction against the canonical preimage before sending. [TypeSafe Choice](https://docs.typesafe.ai/primitives/choice) · [TypeSafe Noul](https://docs.typesafe.ai/primitives/noul)

| Primitive | Native question order and mapping | Inverse used for verification |
|---|---|---|
| `noul` | `type` is `"noul"`, followed by `instructions: {"task": <instructions>, "candidate_description": <scope>}`. The instructions object carries both pieces of text. | Read `task` as canonical instructions and `candidate_description` as scope. Use the question key as the skill ID. |
| `choice` | `type` is `"choice"`, followed by `instructions` unchanged and `criteria` as the object built by inserting each option's `key: text` in array order, including the sentinel. | Rebuild the ordered option array from the criteria object's decoded entry order. Keep the group key. |

For `semantic_input_sha256`, independently extract state, the common task instructions and keyed descriptions from **each native rendered request**. Require all questions in an arm to agree on the task instructions, remove Choice sentinels, and order the extracted candidates by the preregistered `candidates` ID sequence. Require a one-to-one match with that sequence and its texts. Hash the semantic input object above. P10 uses `Evaluate relevance.` in both primitives and proves the two independent projections hash identically. Cross-primitive rows are diagnostic and excluded from same-primitive promotion.

Run five untimed warm-ups per endpoint. Measure promotion at steady state (`concurrency=1`), with optional separately reported burst measurements (`concurrency=4`).

## 5. Score validation, partition and promotion metrics

Use the procedure below for parity and Delta C. E1 keeps the baseline-equivalence raw Choice cutoff covered in R05 and R18.

1. Validate **requested membership** as well as values. For Noul, the entire turn is one validation unit across all request chunks. Its returned key set must equal the requested set, with finite scores in `[0,1]`. A missing, extra, null, nonfinite or out-of-range score invalidates the whole Noul response. For Choice validate each requested group separately. Its skill keys must match its requested options, every score and its sentinel must be finite and in `[0,1]`, and `abs(sum(skill probabilities) + sentinel - 1) <= 0.001`. Missing or malformed groups are invalid. An undeclared or repeated group ID makes the Choice response envelope invalid. No missing score gets a numeric replacement.
2. Zero valid groups or units yields `ERROR` with empty ranks and no partition. Otherwise calculate Noul $s_i=p_i$ and Choice $s_i=r_i$, with $r_i=0$ if $p_i+p_{\rm none}=0$ and $r_i=p_i/(p_i+p_{\rm none})$ otherwise. The ratio is invariant under common positive scaling of both operands. Set every skill in a valid Choice group with `p_none >= tau_none_max` to `NONE` before ranking or applying caps. Invalid-group keys have no score or partition, even if other groups are valid.
3. Sort surviving valid keys by `(s_i DESC, skill_id ASC)`. Assign up to `max_required` skills with `s_i >= tau_required` to `REQUIRED (2)`. From the remaining sorted keys assign up to `max_optional` with `s_i >= tau_optional` to `OPTIONAL (1)`, including overflow from the required tier. Other valid keys are `NONE (0)`. The default thresholds are `required=0.65`, `optional=0.35`, `none_max=0.70`, with caps `3/3`. Require `0 <= tau_optional <= tau_required <= 1`. Fixture probability arithmetic uses the exact decimal JSON inputs for comparisons, including simplex tolerance and equal scores.
4. Filter the sorted list to final `REQUIRED` and `OPTIONAL`. Top-1 is its first member and Top-3 is its first three. An empty list yields `ABSTAIN`. Otherwise the turn is `RECOMMEND`. A partially invalid Choice turn can yield either local decision, but increments the invalid-response numerator and is excluded from the valid paired holdout. Probabilistic metrics use $s_i$ before veto and caps on the fully valid paired population. Retain raw Choice probabilities for diagnostic reporting.

P04a/P04b/P23 produce Noul `ERROR` for null/missing and all-invalid keys. P20 preserves the valid Choice group's `RECOMMEND` and P25 yields `ABSTAIN` after vetoing its sole valid group. P21 yields `ERROR` with both groups invalid. P22 has `p_none = 0.70` with a score $0.25/(0.25+0.70)>0.20$ and still yields empty ranks and `ABSTAIN`. P24 includes exact required and optional equality. For a permutation keyed flip rate, compare complete final partitions by skill ID and divide the count of changed classes by the common candidate count.

### Frozen holdout populations and operands

Preregister attempted holdout turn IDs and candidate IDs, gold binary relevance and gold abstention (`1` iff an adjudicated turn has zero gold-relevant skills), primitive and thresholds. Every locked turn is attempted on both arms, with one observation per arm and turn. There is no fallback, retry or cross-mode substitution during scored parity. A pair is valid iff both arms have a 2xx score response, all requested units valid, attested revisions, matching canonical content and full locked membership. Use that population for all promotion quality metrics, including any pair on which one or both arms abstain. Report the count of valid paired turns and require at least 120 **for each** primitive. Rates and end-to-end RTT include non-pairs.

Undefined required metrics are `null` with a reason. Rates are undefined with zero attempted turns. Deltas use B minus A on the same paired population and are undefined if either operand is undefined. The decision table uses unrounded point estimates. Gold error metrics compare predictions to gold. Agreement and inter-arm error compare A to B.

| Metric | Frozen population, denominator and calculation |
|---|---|
| Invalid-response rate | Per arm, 2xx turns with an invalid response envelope or at least one invalid score unit divided by all attempted holdout turns. Count each defective turn once. |
| Error/timeout rate | Per arm, count failed turns once in mutually exclusive buckets `timeout` (client deadline), `transport` (no final HTTP response and no deadline), `http_3xx` (redirects disabled), `http_429`, `http_other_4xx`, `http_5xx`. Divide their sum by all attempted holdout turns. An unexpected final status outside 200–599 is a transport protocol failure. A defective 2xx belongs to invalid-response rate. |
| Warm p95 RTT | Per arm, client monotonic elapsed milliseconds from send to terminal outcome for every attempted holdout turn, including elapsed time at deadline/error. Sort and take 1-indexed rank `ceil(0.95 × N)`. For multiple chunks time the whole turn. |
| Top-1 / Top-3 | Divide exact Top-1 matches by valid paired turns, with dual abstention matching the empty rank. Top-3 is the mean Jaccard of final sets. Dual empty scores 1. Report both metrics again on the slice with at least one recommendation. |
| Pooled Spearman | Pearson correlation of the average mid-ranks of both score vectors over every valid paired `(turn_id, skill_id)`, including single-candidate turns. Fewer than two units or zero rank variance yields null. Report per-turn median/IQR over defined correlations only. |
| Partition Cohen kappa | Quadratic disagreement weights $w_{ij}=(i-j)^2/4$ for classes $0,1,2$. Observed loss is $\sum w_{ij} n_{ij}/N$ over valid paired keys and expected loss is $\sum w_{ij}n_{i+}n_{+j}/N^2$. Report $1-D_o/D_e$. Zero expected disagreement yields null. |
| Krippendorff alpha | Nominal distance $d(i,j)=1$ for unequal partition classes and $0$ otherwise. Define units as every locked `(turn_id, skill_id)`. Exclude orphan ratings on invalid pairs in both arms. Only valid paired units contribute their two ratings. With $N$ such units, $D_o$ is the fraction of mismatched units, $D_e=\sum_{i\ne j}n_i n_j/[2N(2N-1)]$ from pooled class counts. Report $1-D_o/D_e$. Zero denominator or expected disagreement yields null. |
| Abstention agreement / kappa / gold F1 | On valid paired turns collapse decisions to binary abstention. Agreement is exact matches divided by valid pairs, and Cohen kappa uses ordinary unweighted binary disagreement. For each arm use $F1=2TP/(2TP+FP+FN)$ with gold abstention positive. Undefined when its denominator is zero. |
| Gold Brier, LogLoss, ECE, AUROC | For each arm per primitive use all valid paired keys with their binary gold labels and $s_i$. Divide Brier and log loss sums by paired key count. Clip only the log loss arguments to $[10^{-7},1-10^{-7}]$. Use pairwise 10-bin ECE from [methodology §3.2](methodology.md#32-routing-incorporation--calibration-metrics). Compute AUROC as positive-negative ranking wins plus half of ties divided by all positive-negative pairs. No valid keys or single-class AUROC yields null. |
| Gold MAE / inter-arm MAE and MaxAE | Gate uses B's mean $\lvert s_{i,B}-y_i\rvert$ over valid paired keys. Separately report mean and max of $\lvert s_{i,B}-s_{i,A}\rvert$ on the same population, plus inter-arm raw Choice MAE. Empty populations yield null. |
| Cost | Per arm, total actual billed input/output and service/platform/GPU costs during attempted holdout, multiplied by $1000/N$ attempted turns. Use the frozen list rate or an explicitly pinned quote. An unknown component required by the selected tariff makes cost null. Record the promotional price case separately. |

Examples are paired and assume that the other metrics pass unless the condition under test sets an earlier verdict.

- **Weights and distance.** Use 60 Noul abstention turns with two negatives scored `0.04` on both arms and 60 recommendation turns with one positive scored `0.95` on both arms. On 15 of the recommendation turns add a negative scored `0.34/0.36` (A/B) and a positive scored `0.67/0.64`. Paired classes are `(0,0) × 120, (2,2) × 60, (0,1) × 15, (2,1) × 15`. Quadratic kappa is `76/83 ≈ 0.916`, unweighted kappa is `19/26 ≈ 0.731`, and nominal alpha is `2237/3075 ≈ 0.727`. Alpha alone fails its promotion floor, so the verdict is `NEEDS_THRESHOLD_CALIBRATION`. Treating alpha as quadratic would clear that floor. If an extra malformed turn carries another apparent class-0 rating on A, neither arm contributes that unit to kappa or alpha. The malformed arm's invalid rate still increments.
- **Paired validity and rate accounting.** With 121 attempted turns, one 2xx partial Choice response and one HTTP 429 on B leave 119 valid pairs, a B invalid rate of `1/121`, an error rate of `1/121`, and an `INCONCLUSIVE` verdict. Counting the partial response as an eligible pair would clear the sample floor. With 120 valid pairs plus three terminal HTTP 429s, the error rate is `3/123 > 0.02` and the verdict is `REJECT_OPERATIONAL`.
- **Gold versus inter-arm error.** With 60 recommendation turns with paired gold `(1,0)` and identical A/B probabilities `(0.88,0.12)`, and 60 abstention turns with paired gold `(0,0)` and identical probabilities `(0.12,0.12)`, inter-arm MAE is `0`, B gold MAE `0.12`, and Brier/ECE deltas `0`. All agreement gates pass. The gold MAE failure triggers probability calibration.

## 6. Ordered decision gates

Evaluate the rows in order and stop at the first match. A known value is finite and defined. Define the two calibration predicates and shared eligibility before applying the table.

- Probability passes iff B gold MAE `<= 0.10`, Brier delta `<= +0.02` and ECE delta `<= +0.02`.
- Thresholds pass iff quadratic kappa and nominal alpha are each `>= 0.80`, abstention agreement is `>= 0.90`, abstention kappa is `>= 0.70`, and gold abstention F1 delta is `>= -0.02`.
- Promotion eligibility requires 120 valid paired turns, both arm RTT and all quality-gate metrics known, pooled Spearman `>= 0.85`, Top-1 agreement `>= 0.85` and a satisfied cost policy. Calibration additionally requires absolute AUROC delta `<= 0.02`. A threshold calibration predicate can overlap with divergence through a low abstention kappa or severely negative gold abstention F1 delta. Row 4 resolves that overlap first. Mixed probability and threshold failures enter probability calibration first, then require a new evaluation.

| Priority | Verdict | First matching condition | Action |
|---|---|---|---|
| 1 | `REJECT_UNSAFE` | Inexact pin, missing/unverified/mismatched attestation on a score, same-primitive content mismatch, either invalid-response rate `> 0.01`, or leaked secret | Fix scorer or client contract |
| 2 | `REJECT_OPERATIONAL` | Either error/timeout rate `> 0.02` or either warm p95 RTT `> 2000 ms` | Reject interactive use |
| 3a | `REJECT_COST` | Cap enabled, B cost known and B cost strictly exceeds cap | Reject on cost |
| 3b | `INCONCLUSIVE` | Cap enabled and B cost unknown, or no cost policy selected | Resolve cost. Missing policy exits with code 2. |
| 4 | `REJECT_DIVERGENT` | At least 120 valid paired turns and any known value violates a divergence floor. Floors are rho `0.75`, Top-1 `0.75`, abstention kappa `0.60`, gold abstention F1 delta `-0.05` and AUROC delta `-0.05`. | Reject substitution |
| 5 | `DROP_IN_PARITY` | Promotion eligibility, thresholds pass and probability passes | Use identical thresholds |
| 6a | `NEEDS_THRESHOLD_CALIBRATION` | Calibration eligibility, probability passes and thresholds fail | Refit thresholds on `val` only |
| 6b | `NEEDS_PROBABILITY_CALIBRATION` | Calibration eligibility and probability fails | Fit a monotone calibrator on `val` only |
| 7 | `INCONCLUSIVE` | Remaining cases, including insufficient pairs, undefined required metrics and borderline rho or Top-1 | Resolve the failing condition |

Both recalibration paths require fresh preregistered holdout data. Cost equality satisfies the cap. In smoke assertions, `precedence_rank` is the integer prefix of the table row. P16/P16a–d cover over-cap with divergence, cap equality, unknown cost with divergence, and unsafe with over-cap or unknown cost. P17 overlaps rows 4 and 6a. P17a–d cover calibration, borderline Top-1 and mixed calibration failures.
