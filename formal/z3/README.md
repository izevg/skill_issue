# Z3 SMT Verification Suite (`formal/z3/`)

Formal SMT-LIB2 and Z3py proofs covering every Z3-targeted invariant in
`docs/specs/core/activation-and-formal-invariants.md` and
`docs/specs/core/session-state-machine.md`, plus negative counterexample
controls confirming mutated invariants produce `sat` witness models.

## Layout (Rule of Four)

```text
formal/z3/
  README.md
  manifest.json
  verify.py
  smt/
    activation_hysteresis.smt2
    quantization_and_rank.smt2
    circuit_breaker_and_replay.smt2
    path_and_patch.smt2
  py/
    activation_proofs.py
    ranking_proofs.py
    state_and_breaker_proofs.py
    safety_proofs.py
  governor/
    governor.smt2
    governor_proofs.py
    read_guard_proofs.py
```

`manifest.json` lists the obligation IDs in each SMT-LIB2 model and the
obligations in each Z3py module with their required verdicts, keyed by relative
POSIX path discovered recursively under `formal/z3/`. The verifier rejects
hidden entries, directory walk errors, duplicate JSON keys, and missing,
duplicate, or unexpected files or obligations.

Each SMT-LIB2 file defines its obligations as nullary Boolean functions named
`obl_<ID>`. The verifier runs a separate query for each ID by appending an
assertion of its negation and a solver check. Each query must return `unsat`.
The models contain only declarations and definitions. The verifier rejects
model-wide assertions and commands such as `echo`, `check-sat`, `exit`, and
`set-option`, including output redirection.

## Run Commands

Run the unified verifier (pre-scans `.smt2` files, executes CLI `z3`, runs all
Z3py theorem suites, and checks all negative counterexample controls):

```sh
uv run --python /opt/homebrew/bin/python3.13 --with z3-solver python formal/z3/verify.py
```

On macOS with `mise`, invoke `/opt/homebrew/bin/python3.13` explicitly (or
prepend `/opt/homebrew/bin` to `PATH`) to avoid shim recursion.

To run one obligation directly with the Z3 CLI, append its negation and solver check.

```sh
{
  cat formal/z3/smt/activation_hysteresis.smt2
  printf '\n(assert (not obl_THM-ACT-02-OVERFLOW))\n(check-sat)\n'
} | /opt/homebrew/bin/z3 -in -smt2
```

## Theorem Traceability Matrix

| Theorem ID | Property | SMT-LIB2 Model | Z3py Proof | Negative Control (`sat`) |
| --- | --- | --- | --- | --- |
| `THM-ACT-01` | Required & optional caps preserved | `smt/activation_hysteresis.smt2` | `py/activation_proofs.py` | `NEG-ACT-01` missing cap guard |
| `THM-ACT-02` | Post-hysteresis abstention equivalence & deadband retention | `smt/activation_hysteresis.smt2` | `py/activation_proofs.py` | `NEG-ACT-02` premature global floor kill |
| `THM-ACT-03` | Hysteresis deadband stability for push candidates | `smt/activation_hysteresis.smt2` | `py/activation_proofs.py` | `NEG-ACT-03` missing hysteresis drops `Required` |
| `THM-ACT-04` | Integer EMA boundedness `[0..10000]` & idempotence | `smt/activation_hysteresis.smt2` | `py/activation_proofs.py` | `NEG-ACT-04` broken complement weight overflows |
| `THM-ACT-05` | General inductive mutual exclusion of symmetric conflicts | `smt/activation_hysteresis.smt2` | `py/activation_proofs.py` | `NEG-ACT-05` asymmetric conflict breaks induction |
| `THM-ACT-06` | Exact UTF-8 budget, with 69-byte plain and 76-byte escaped C1 frames | `smt/activation_hysteresis.smt2` | `py/activation_proofs.py` | `NEG-ACT-06` 48-byte wrapper undercount at 17 tokens |
| `THM-RANK-02` | Strict total order on `(-score_bps, scope_ord, skill_ord)`, no signed-zero anomaly | `smt/quantization_and_rank.smt2` | `py/ranking_proofs.py` | `NEG-RANK-02` missing scope tie-break |
| `THM-RANK-04` | Half-up rational quantization clamping, monotonicity, exact fixtures | `smt/quantization_and_rank.smt2` | `py/ranking_proofs.py` | `NEG-RANK-04` half-to-even drift & unclamped overflow |
| `THM-CB-02` | Closed failure threshold, immediate `auth` open & epoch fence | `smt/circuit_breaker_and_replay.smt2` | `py/state_and_breaker_proofs.py` | `NEG-CB-02` off-by-one threshold |
| `THM-CB-03` | Full claim/takeover/policy/epoch state machine | `smt/circuit_breaker_and_replay.smt2` | `py/state_and_breaker_proofs.py` | `NEG-CB-03a..f` cooldown bypass, boundary takeover, wrong owner, epoch, expiry, stale closed |
| `THM-SM-07` | Separate receipt/apply/push_attempt, prune cutoff, rollback & tombstone | `smt/circuit_breaker_and_replay.smt2` | `py/state_and_breaker_proofs.py` | `NEG-SM-07a..b` equal-watermark duplicate apply & missing tombstone |
| `THM-SM-11` | Recommended binding suppression without re-ask or armed cooldown | `smt/circuit_breaker_and_replay.smt2` | `py/state_and_breaker_proofs.py` | `NEG-SM-11` pin bypasses suppression |
| `THM-PATH-01` | Verified anchor, rooted component walk & separate read handle | `smt/path_and_patch.smt2` | `py/safety_proofs.py` | `NEG-PATH-01` string prefix accepts `/a/bc/x` (single path) |
| `THM-PATH-04` | Shared pre-I/O & symlink target lexical rejection (`WalkOutcome` + open trace) | `smt/path_and_patch.smt2` | `py/safety_proofs.py` | `NEG-PATH-04a..b` missing `..` underflow & unscanned symlink target |
| `THM-PATCH-01` | Ownership-keyed parsed sequence doc patch idempotence | `smt/path_and_patch.smt2` | `py/safety_proofs.py` | `NEG-PATCH-01` blind append breaks doc idempotence |
| `THM-RG-01` | A full-success event requires all seven read flags clear and a successful, complete host result. Every denial preserves the binding. | `governor/governor.smt2` | `governor/read_guard_proofs.py` | `NEG-RG-01` missing full-candidate guard |
| `THM-RG-02` | Authorized pending and unsolicited reads share MCP/CLI presence and suppression. Denial preserves both fields, and retirement blocks late receipts for the same invocation. | `governor/governor.smt2` | `governor/read_guard_proofs.py` | `NEG-RG-02` missing host visibility receipt; `WIT-RG-02a`/`WIT-RG-02b` pending & unsolicited witnesses |
| `THM-RG-03` | Scoped touch, snapshot consume, and expiry preserve concurrent evidence. Fork and generation invalidation start with empty destination evidence. | `governor/governor.smt2` | `governor/read_guard_proofs.py` | `NEG-RG-03` naive `pending=0` clear drops concurrent touch |
| `THM-GOV-01` | Two serialized POST attempts enforce exact debit, denial invariance, rolling-minute expiry from timestamped permits, and whole-phase retry and fallback gates. | `governor/governor.smt2` | `governor/governor_proofs.py` | `NEG-GOV-01a` stale race, `NEG-GOV-01b` missing embargo, `NEG-GOV-01c` drop cooldown, `NEG-GOV-01d` drop Retry-After; `WIT-GOV-01` grant witness |
| `THM-GOV-02` | `decide()` enforces auth, strict `< TTL`, complete payload, 11-field key equality, zero debit & no promotion on skip/hit | `governor/governor.smt2` | `governor/governor_proofs.py` | `NEG-GOV-02a` non-strict `<= TTL`, `NEG-GOV-02b` omitted key fields; `WIT-GOV-02` cache hit witness |

The activation partition theorem checks three symbolic ranked positions. The
cap and conflict theorems also check preservation at a single scan step. The
path fixtures use a protected filesystem view and already-pinned handles to
check two consecutive opens. Lexical preflight checks a base case and an
inductive step for every consumed token, with a separate guard for subsequent
opens.

## Quantization Correspondence Fixtures

Verified via exact rational arithmetic in `py/ranking_proofs.py`:

- `0.35005 -> 3501`
- `0.350049999 -> 3500`
- `0.35015 -> 3502`
- `0.00005 -> 1`
- `-0.0`, `+0.0 -> 0` (plus IEEE-754 `Float64` `fpIsZero` check)
- `-0.5`, `-1e-9 -> 0` and `1.00001`, `1.5 -> 10000`
- `1/32 -> 313`, `nextafter(1/32, 0.0) -> 312`, `nextafter(1/32, 1.0) -> 313`
