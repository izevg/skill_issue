# Formal Verification Recipe (Lean 4 + Z3/Z3py + Specular TLC)

**Mandatory prerequisite:** Lean 4, Z3/Z3py, and Specular (TLA+/TLC) proofs MUST pass before
product code merges to `release/X.Y.Z` or `main`.

Run all three gates together with the unified fail-fast runner:

```sh
bash .github/scripts/verify-formal.sh
```

Formal verification targets the small, high-stakes state machines and safety invariants at the core
of `skill-issue`: session delivery state, deduplication, staleness/compaction recovery,
circuit-breaker behavior, hysteresis bounds, and path containment.

## Active formal verification suites

All Wave 2 / 2.5 formal verification suites are landed and passing on `release/0.1.0`:

- `formal/lean/` with `SkillIssueFormal/Audit.lean` and `theorem-inventory.txt` (**48 Lean 4
  theorems**, `0 sorry`, `0` custom axioms, including
  `formal/lean/SkillIssueFormal/Governor/{Model,ReadGuardTheorems,GovernorTheorems,LedgerTheorems}.lean`).
- `formal/z3/` with `verify.py`, `manifest.json`, declaration-only SMT-LIB2 models (`obl_*`
  nullary Boolean obligations: **33 SMT obligations (`unsat`) across 5 models** — `smt/*.smt2` and
  `governor/governor.smt2`), and Z3py modules (**27 Z3py theorems (`unsat`)**, **32 negative
  controls (`sat`)**, and **4 positive witnesses (`sat`)** across 6 modules including
  `governor/governor_proofs.py` and `governor/read_guard_proofs.py`; `uv run --with z3-solver`).
- `formal/specular/` with `run_tlc.sh` (**4 TLA+ models / 5 positive TLC configs / 6
  negative-control fault configs** — `SessionDelivery`, `CircuitBreakerLease`, `GuardedPatch`, and
  `governor/InvocationGovernor` — on Java 21 `temurin-21`).

The governor and read-guard proofs (`THM-RG-01`..`03` and `THM-GOV-01`..`02`) are verified by
`bash .github/scripts/verify-formal.sh`, including
`formal/specular/governor/{InvocationGovernor.tla,InvocationGovernor.cfg,InvocationGovernorStaleDebitFault.cfg,InvocationGovernorFilteredReadFault.cfg}`.

All three directories follow the [Rule of Four](../../AGENTS.md#the-rule-of-four-48). Before
releasing or pushing merged `release/0.1.0` to `main`, a mandatory **`gpt-6.3-astra` (`high`)**
acceptance audit reviews the integrated specs, proofs, code, and gate outputs.

## Lean 4 requirements and commands

Run from the repository root with Bash, Lean 4, and Python 3. The checked-in `theorem-inventory.txt`
contains one fully qualified Lean name per line for every gated theorem. `SkillIssueFormal/Audit.lean`
imports `SkillIssueFormal` and runs a custom `#audit <theorem>` command (using `collectAxioms`) for
each of the 48 active theorems (including `Governor/` obligations for `THM-RG-01`..`03` and
`THM-GOV-01`..`02`), emitting one line per theorem regardless of name length (`'<name>' does not
depend on any axioms` or `'<name>' depends on axioms: [...]`). Review inventory and audit changes
against the proofs and traceability matrix. The verifier also collapses indented continuation lines
**only while inside an unclosed `'...' depends on axioms: [` bracketed list** and rejects every
other continuation or unclosed list. Every result must report either an explicit axiom-free theorem
or a nonempty list containing only `propext`, `Classical.choice`, and `Quot.sound`.

```bash
set -euo pipefail
cd formal/lean

# Scan source text including comments, excluding Lake's dependency and build tree.
scan_status=0
grep -arnE --include='*.lean' --exclude-dir=.lake \
  '(^|[^[:alnum:]_])(sorry|sorryAx|admit|axiom)([^[:alnum:]_]|$)' . || scan_status=$?
case "$scan_status" in
  1) ;;
  0) echo "error: forbidden Lean token (sorry, sorryAx, admit, or axiom) found" >&2; exit 1 ;;
  *) printf 'error: Lean source scan failed (grep exit %s)\n' "$scan_status" >&2; exit 1 ;;
esac

lake build

audit_file=$(mktemp)
trap 'rm -f "$audit_file"' EXIT
lake env lean SkillIssueFormal/Audit.lean > "$audit_file"
cat "$audit_file"

python3 - theorem-inventory.txt "$audit_file" <<'PYTHON'
import re
import sys
from pathlib import Path

inventory = Path(sys.argv[1]).read_text(encoding="utf-8").splitlines()
if not inventory or any(not name or name != name.strip() for name in inventory):
    sys.exit("error: expected one theorem name per inventory line")
expected = set(inventory)
if len(expected) != len(inventory):
    sys.exit("error: duplicate theorem in inventory")

raw_lines = Path(sys.argv[2]).read_text(encoding="utf-8").splitlines()
open_list = re.compile(r"'[^']+' depends on axioms: \[[^\]]*$")
logical_lines = []
in_axiom_list = False
for raw in raw_lines:
    if raw and raw[0].isspace():
        if not in_axiom_list:
            sys.exit(f"error: malformed Lean axiom result (unexpected continuation): {raw!r}")
        logical_lines[-1] = f"{logical_lines[-1].rstrip()} {raw.strip()}"
        if "]" in raw:
            in_axiom_list = False
    else:
        if in_axiom_list:
            sys.exit(f"error: unclosed Lean axiom list before: {raw!r}")
        logical_lines.append(raw)
        if open_list.fullmatch(raw):
            in_axiom_list = True
if in_axiom_list:
    sys.exit("error: unclosed Lean axiom list at end of audit output")

allowed = {"propext", "Classical.choice", "Quot.sound"}
result = re.compile(r"'(.+)' (?:does not depend on any axioms|depends on axioms: \[([^\]]*)\])")
seen = set()
for line in logical_lines:
    match = result.fullmatch(line)
    if not match:
        sys.exit(f"error: malformed Lean axiom result: {line!r}")
    theorem, dependencies = match.groups()
    if theorem not in expected or theorem in seen:
        sys.exit(f"error: unexpected or duplicate Lean axiom result: {theorem}")
    seen.add(theorem)
    if dependencies is not None:
        names = [name.strip() for name in dependencies.split(",")]
        if not set(names) <= allowed or len(names) != len(set(names)):
            sys.exit(f"error: invalid or disallowed axioms for {theorem}: [{dependencies}]")

missing = expected - seen
if missing:
    sys.exit(f"error: missing Lean axiom results: {', '.join(sorted(missing))}")
print(f"lean axiom audit: {len(seen)} theorem(s) verified")
PYTHON
```

## Z3py and Z3 SMT requirements and commands

The unified runner verifies the manifest-driven Z3 suite via a single fail-closed entrypoint (after
checking that `formal/z3/verify.py`, `formal/z3/manifest.json`, and the `z3` binary exist):

```sh
uv run --with z3-solver python formal/z3/verify.py
```

`formal/z3/verify.py` enforces exact set equality against `formal/z3/manifest.json` for both:

1. **Declaration-only SMT-LIB2 models (`formal/z3/smt/*.smt2` and
   `formal/z3/governor/governor.smt2`):** Before running `verify.py`,
   `verify-formal.sh` recursively enumerates **every** `.smt2` file anywhere under `formal/z3/`
   (including top-level `formal/z3/*.smt2`) and fails closed on any stray or missing file relative
   to `manifest.json`. Allowed top-level commands are strictly `set-logic`, `declare-sort`,
   `define-sort`, `declare-const`, `declare-fun`, `declare-datatype`, `declare-datatypes`, and
   `define-fun` (rejecting raw `assert`, `echo`, `check-sat`, `exit`, and all `set-option`
   commands). Each obligation is declared as an unquoted nullary Boolean `define-fun obl_<ID> () Bool ...`.
   For every `<ID>` in `manifest.json`, `verify.py` appends `(assert (not obl_<ID>))` and
   `(check-sat)`, invokes `z3 -in -smt2`, and requires exit `0`, empty `stderr`, and stdout equal
   to exactly one `unsat\n` line.
2. **Z3py proof modules (`formal/z3/py/*.py` and `formal/z3/governor/*.py`):** `verify.py`
   compares the exact obligation ID set and each declared and solver-returned verdict (`unsat` for
   theorems, `sat` for negative-control mutations `NEG-*` and positive witnesses `WIT-*`) against
   `manifest.json`. For every `sat` result, `verify.py` uses `format_witness` to format the
   returned model (up to 6 sorted model declarations) and prints the witness to stdout without
   asserting exact model values against `manifest.json`.

Investigate any unexpected `sat` theorem result or `unsat` negative control as a proof defect.
(`.github/scripts/verify-formal.sh` probes candidate Python interpreters via `python -c "import sys"`
before using them so an unusable shim ahead of a working interpreter is skipped cleanly.)

## Specular (TLA+/TLC) requirements and commands

Specular models concurrent transitions, session compaction/resume interleavings, and atomic-lease
circuit-breaker behavior in TLA+, verified by TLC under the pinned JDK 21 (`temurin-21`) in
`.mise.toml`:

```sh
bash formal/specular/run_tlc.sh
```

A Specular gate passes only when `run_tlc.sh` exits `0` with zero invariant or deadlock
violations. `.github/scripts/verify-formal.sh` fails fast if `formal/specular/run_tlc.sh` is missing
or exits non-zero.

## Traceability matrix (formal invariants → Rust domain)

Each formal theorem maps to a specific invariant in `crates/domain/` (and corresponding
property/replay tests):

| ID | Invariant | Engine | Planned Rust owner |
| --- | --- | --- | --- |
| `INV-01` | **Delivery honesty:** `recommended` and `load_requested` never imply `delivered`; only confirmed load transitions to `delivered` | Lean 4 + Specular TLC | `skill-issue-domain` delivery state machine |
| `INV-02` | **Deduplication:** an active `(session_id, skill_id, version, generation)` in `delivered` is never re-recommended without a generation/version change | Lean 4 + Specular TLC | `skill-issue-domain` activation policy |
| `INV-03` | **Event idempotency:** replaying an already processed `(session_id, event_id)` leaves delivery state unchanged | Lean 4 | `skill-issue-domain` event fold |
| `INV-04` | **Scope isolation:** state transitions for session/worktree `A` never mutate or suppress recommendations for distinct session/worktree `B` | Lean 4 + Specular TLC | `skill-issue-domain` state map |
| `INV-05` | **Stale invalidation:** bumping a skill version fingerprint or advancing context generation marks prior `delivered` entries `stale` | Lean 4 + Specular TLC | `skill-issue-domain` staleness transition |
| `INV-06` | **Hysteresis & abstention bounds:** entry threshold `≥` exit threshold; scores below abstention floor emit zero recommendations | Z3 / Z3py | `skill-issue-domain` coherence/policy thresholds |
| `INV-07` | **Circuit-breaker transitions:** consecutive live transport failures open the breaker at threshold `N`; half-open allows bounded probe; success resets to closed | Z3 / Z3py + Lean 4 + Specular TLC | `skill-issue-adapters` `/v1/systemone` circuit breaker |
| `INV-08` | **Path containment:** canonicalized resource/skill path stays strictly prefixed by a configured trusted root | Lean 4 / Z3py | `skill-issue-adapters` skill root scanner & loader |
| `THM-RG-01` | **Filtered/partial read non-promotion:** range, filter, pipe, redirect, truncation, transformation, or unverifiable success never creates a full-success event or new native presence | Lean 4 + Z3 / Z3py | `skill-issue-domain` `ReadGuard` classifier |
| `THM-RG-02` | **Authorized native delivery:** new native presence requires `FullReadCandidate` plus one authorized branch (matched pending or verified unsolicited receipt) and yields the same suppression as MCP/CLI | Lean 4 + Z3 / Z3py | `skill-issue-domain` `ReadGuard` + delivery FSM |
| `THM-RG-03` | **TouchSet isolation & partial clear:** workspace touches spend zero POSTs, are idempotent, preserve concurrent newer bits `N \ P` on consume, and reset on invalidation/fork | Lean 4 + Z3 / Z3py | `skill-issue-domain` `TouchSet` & `Focus` |
| `THM-GOV-01` | **Physical POST admission & backoff:** atomic grant increments counters by `1` within cap, denial adds `0`, rolling minute ≤ `M`, no grant during `retry_until_ms`/breaker/expired deadline | Lean 4 + Z3 / Z3py + Specular TLC | `skill-issue-domain` `InvocationGovernor` + `state.db` debit |
| `THM-GOV-02` | **Exact cache identity & non-promotion:** cache hit requires authorization, freshness (`0 <= now - created < TTL`), valid complete observations, and full typed key equality; hits grant zero permits and never confirm delivery | Lean 4 + Z3 / Z3py | `skill-issue-domain` + `scores.sqlite3` adapter |

## Maintaining proofs

- Change the specification and formal proof **first** whenever modifying a state transition,
  deduplication key, threshold inequality, or circuit-breaker rule.
- Update the matching Rust types and replay tests in the same PR.
- Keep models small, readable, and faithful to the Rust implementation; document any abstraction
  gap explicitly in the proof header.
- Never claim a property is formally verified unless its theorem passes in CI with zero `sorry` and
  zero custom axioms.
