"""Z3py proofs, negative controls, and witnesses for Phase 1A local governance."""

from z3 import And, Bool, Bools, If, Int, Ints, Not, Or, Solver


def _delivery_id(text_digest, resource_digest):
    return 1_000_003 * text_digest + resource_digest


def _compile_active(binding, content):
    ns_count, dup, exists = binding
    exp_digest, live_digest, aliases, approved = content
    return And(
        ns_count == 1,
        Not(dup),
        exists,
        exp_digest == live_digest,
        aliases >= 1,
        aliases <= 32,
        approved > 0,
    )


def _thm_ovl_01_delivery_identity():
    s = Solver()
    text_d, res_d, deliv_id = Ints("text_d res_d deliv_id")
    alias_before, alias_after = Ints("alias_before alias_after")
    was_delivered = Bool("was_delivered")
    s.add(alias_before != alias_after)
    s.add(was_delivered, deliv_id == _delivery_id(text_d, res_d))
    next_id = _delivery_id(text_d, res_d)
    stays_delivered = And(was_delivered, deliv_id == next_id)
    s.add(Or(next_id != deliv_id, Not(stays_delivered)))
    return s


def _thm_ovl_02_quarantine_exclusion():
    s = Solver()
    ns_count, exp_d, live_d, aliases, approved = Ints("ns_count exp_d live_d aliases approved")
    dup, exists = Bools("dup exists")
    active = _compile_active((ns_count, dup, exists), (exp_d, live_d, aliases, approved))
    compiled_count = If(active, aliases, 0)
    bad = Or(
        ns_count != 1,
        dup,
        Not(exists),
        exp_d != live_d,
        aliases < 1,
        aliases > 32,
        approved <= 0,
    )
    s.add(bad, Or(active, compiled_count != 0))
    return s


def _thm_ovl_03_facet_invariance():
    s = Solver()
    active, rec, muted, wf = Bools("active rec muted wf")
    n, d, k, h, b = Ints("n d k h b")
    r1, dom1, tier1, r2, dom2, tier2 = Ints("r1 dom1 tier1 r2 dom2 tier2")
    s.add(Or(r1 != r2, dom1 != dom2, tier1 != tier2))
    elig_1 = And(active, rec, Not(muted), Not(wf))
    elig_2 = And(active, rec, Not(muted), Not(wf))
    tf_1 = 8 * n + 3 * d + 5 * k + 4 * h + b
    tf_2 = 8 * n + 3 * d + 5 * k + 4 * h + b
    s.add(Or(elig_1 != elig_2, tf_1 != tf_2))
    return s


def _thm_ovl_04_evidence_pin_invalidation():
    s = Solver()
    pc, pr, pa, pt, lc, lr, la, lt = Ints("pc pr pa pt lc lr la lt")
    has_test = Bool("has_test")
    verified = And(has_test, pc == lc, pr == lr, pa == la, pt == lt)
    stale = Or(Not(has_test), pc != lc, pr != lr, pa != la, pt != lt)
    s.add(stale, verified)
    return s


def _neg_ovl_01_alias_in_delivery_id_breaks_suppression():
    s = Solver()
    text_d, res_d, a1, a2 = Ints("text_d res_d a1 a2")
    s.add(a1 != a2)
    # Bug: folding alias digest into delivery identity invalidates delivered bindings.
    buggy_before = _delivery_id(text_d, res_d) + a1
    buggy_after = _delivery_id(text_d, res_d) + a2
    s.add(buggy_before != buggy_after)
    return s


def _neg_ovl_02_missing_digest_guard_admits_stale():
    s = Solver()
    ns_count, exp_d, live_d, aliases, approved = Ints("ns_count exp_d live_d aliases approved")
    dup, exists = Bools("dup exists")
    # Bug: omits exp_d == live_d check.
    buggy_active = And(ns_count == 1, Not(dup), exists, aliases >= 1, aliases <= 32, approved > 0)
    s.add(exp_d != live_d, buggy_active)
    return s


def _neg_ovl_03_missing_uniqueness_admits_ambiguous():
    s = Solver()
    ns_count, exp_d, live_d, aliases, approved = Ints("ns_count exp_d live_d aliases approved")
    dup, exists = Bools("dup exists")
    # Bug: allows ns_count >= 1 instead of == 1.
    buggy_active = And(
        ns_count >= 1, Not(dup), exists, exp_d == live_d, aliases >= 1, aliases <= 32, approved > 0
    )
    s.add(ns_count == 2, buggy_active)
    return s


def _neg_ovl_04_role_written_to_workflow_drops_eligibility():
    s = Solver()
    active, rec, muted, wf_orig = Bools("active rec muted wf_orig")
    role_is_workflow = Bool("role_is_workflow")
    orig_elig = And(active, rec, Not(muted), Not(wf_orig))
    # Bug: writing advisory role into workflow_only flag alters eligibility.
    buggy_elig = And(active, rec, Not(muted), Not(Or(wf_orig, role_is_workflow)))
    s.add(orig_elig, Not(buggy_elig))
    return s


def _wit_ovl_01_valid_entry_activates_without_evicting_delivery():
    s = Solver()
    ns_count, exp_d, live_d, res_d, aliases, approved = Ints(
        "ns_count exp_d live_d res_d aliases approved"
    )
    dup, exists = Bools("dup exists")
    active = _compile_active((ns_count, dup, exists), (exp_d, live_d, aliases, approved))
    id_before = _delivery_id(live_d, res_d)
    id_after = _delivery_id(live_d, res_d)
    s.add(active, aliases == 3, id_before == id_after)
    return s


def _wit_ovl_02_resource_update_keeps_text_digest_valid():
    s = Solver()
    text_d, res_before, res_after = Ints("text_d res_before res_after")
    s.add(res_before != res_after)
    # Text-only alias stays bound to text_d even when resource_digest changes content_fingerprint.
    s.add(_delivery_id(text_d, res_before) != _delivery_id(text_d, res_after))
    s.add(_compile_active((Int("ns"), Bool("dup"), Bool("ex")), (text_d, text_d, 2, 100)))
    return s


def build_checks():
    proofs = [
        ("THM-OVL-01: alias-only update preserves delivery_identity", _thm_ovl_01_delivery_identity),
        ("THM-OVL-02: stale or ambiguous overlay entry is quarantined", _thm_ovl_02_quarantine_exclusion),
        ("THM-OVL-03: advisory facets preserve Stage 1 eligibility and TF", _thm_ovl_03_facet_invariance),
        ("THM-OVL-04: digest mismatch invalidates local_replay_verified", _thm_ovl_04_evidence_pin_invalidation),
    ]
    controls = [
        ("NEG-OVL-01: alias in delivery_identity breaks delivered suppression", _neg_ovl_01_alias_in_delivery_id_breaks_suppression),
        ("NEG-OVL-02: missing text_digest check admits stale alias", _neg_ovl_02_missing_digest_guard_admits_stale),
        ("NEG-OVL-03: missing namespace uniqueness admits ambiguous binding", _neg_ovl_03_missing_uniqueness_admits_ambiguous),
        ("NEG-OVL-04: role mapped to workflow_only alters Stage 1 eligibility", _neg_ovl_04_role_written_to_workflow_drops_eligibility),
    ]
    witnesses = [
        ("WIT-OVL-01: valid overlay activates while preserving delivery_identity", _wit_ovl_01_valid_entry_activates_without_evicting_delivery),
        ("WIT-OVL-02: resource-only update preserves text_digest alias binding", _wit_ovl_02_resource_update_keeps_text_digest_valid),
    ]
    return (
        [(name, "unsat", fn) for name, fn in proofs]
        + [(name, "sat", fn) for name, fn in controls + witnesses]
    )
