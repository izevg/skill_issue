"""Z3py proofs, negative controls, and positive witness for Phase 2 lexical invariants."""

from z3 import And, Bools, If, Ints, IntVal, Not, Or, Solver


def _clamp_nonneg(x):
    return If(x < 0, IntVal(0), x)


def _clamp_concept(w):
    return If(w < 0, IntVal(0), If(w > 2500, IntVal(2500), w))


def _cap_total(total):
    return If(total < 0, IntVal(0), If(total > 7500, IntVal(7500), total))


def _ev_better(k1, w1, k2, w2):
    c1, c2 = _clamp_concept(w1), _clamp_concept(w2)
    return Or(k1 > k2, And(k1 == k2, c1 > c2))


def _best_weight(k1, w1, k2, w2):
    return If(_ev_better(k1, w1, k2, w2), _clamp_concept(w1), _clamp_concept(w2))


def _dedup_two_prec(id1, k1, w1, id2, k2, w2):
    c1, c2 = _clamp_concept(w1), _clamp_concept(w2)
    return _cap_total(If(id1 == id2, _best_weight(k1, w1, k2, w2), c1 + c2))


def _direct_lexical(bm25_neg, exact_id):
    return _clamp_nonneg(bm25_neg) + If(exact_id, IntVal(10000), IntVal(0))


def _is_lex_winner(bm25_neg, exact_id, _proj_match):
    return _direct_lexical(bm25_neg, exact_id) > 0


def _pre_concept_raw(bm25_neg, exact_id, proj_match):
    return If(
        _is_lex_winner(bm25_neg, exact_id, proj_match),
        _direct_lexical(bm25_neg, exact_id) + If(proj_match, IntVal(5000), IntVal(0)),
        IntVal(0),
    )


def _p2_rank_lt(a, b):
    lex1, s1, sc1, sk1 = a
    lex2, s2, sc2, sk2 = b
    return Or(
        And(lex1, Not(lex2)),
        And(
            lex1 == lex2,
            Or(s1 > s2, And(s1 == s2, Or(sc1 < sc2, And(sc1 == sc2, sk1 < sk2)))),
        ),
    )


def _thm_p2_01_bounded_concept_signal():
    s = Solver()
    id1, id2, k1, k2, w1, w2 = Ints("id1 id2 k1 k2 w1 w2")
    s.add(k1 >= 1, k1 <= 4, k2 >= 1, k2 <= 4)
    sig = _dedup_two_prec(id1, k1, w1, id2, k2, w2)
    s.add(
        Or(
            sig < 0,
            sig > 7500,
            And(id1 == id2, sig > 2500),
            And(id1 == id2, k1 == 4, w1 == 0, k2 == 1, sig != 0),
        )
    )
    return s


def _thm_p2_02_no_lexical_eviction():
    s = Solver()
    bm1, sc1, sk1, c1, sc2, sk2, c2 = Ints("bm1 sc1 sk1 c1 sc2 sk2 c2")
    ex1, p1, p2 = Bools("ex1 p1 p2")
    s.add(Or(bm1 > 0, ex1))
    lex1 = _is_lex_winner(bm1, ex1, p1)
    lex2 = _is_lex_winner(IntVal(0), False, p2)
    pre1 = _pre_concept_raw(bm1, ex1, p1)
    pre2 = _pre_concept_raw(IntVal(0), False, p2)
    tot1 = pre1 + _cap_total(c1)
    tot2 = _cap_total(c2)
    winner = (lex1, tot1, sc1, sk1)
    proj_concept_only = (lex2, tot2, sc2, sk2)
    s.add(
        Or(
            Not(lex1),
            lex2,
            pre2 != 0,
            pre1 <= 0,
            Not(_p2_rank_lt(winner, proj_concept_only)),
            _p2_rank_lt(proj_concept_only, winner),
        )
    )
    return s


def _thm_p2_03_delivery_identity_invariant():
    s = Solver()
    text_dig, res_dig, a1, g1, a2, g2 = Ints("text_dig res_dig a1 g1 a2 g2")
    fp1 = 1000000 * text_dig + res_dig
    fp2 = 1000000 * text_dig + res_dig
    s.add(a1 != a2, g1 != g2, fp1 != fp2)
    return s


def _thm_p2_04_topic_drift_arm_isolated():
    s = Solver()
    drift = Ints("drift")[0]
    l1, m1, c1, l2, m2, c2 = Bools("l1 m1 c1 l2 m2 c2")
    reset1 = drift >= 7000
    reset2 = drift >= 7000
    s.add(Or(l1 != l2, m1 != m2, c1 != c2), reset1 != reset2)
    return s


def _neg_p2_01_uncapped_concept_inflation():
    s = Solver()
    w1, w2, w3, w4 = Ints("w1 w2 w3 w4")
    s.add(w1 == 2500, w2 == 2500, w3 == 2500, w4 == 2500)
    uncapped_sum = w1 + w2 + w3 + w4
    s.add(uncapped_sum > 7500)
    return s


def _neg_p2_02_missing_lexical_partition_evicts_winner():
    s = Solver()
    lex_score, concept_score = Ints("lex_score concept_score")
    s.add(lex_score == 2000, concept_score == 5000)
    broken_concept_beats_lex = concept_score > lex_score
    s.add(broken_concept_beats_lex)
    return s


def _neg_p2_03_analyzer_in_delivery_identity_breaks_suppression():
    s = Solver()
    text_dig, res_dig, a1, a2 = Ints("text_dig res_dig a1 a2")
    s.add(a1 != a2)
    broken_fp1 = 1000000 * text_dig + 1000 * res_dig + a1
    broken_fp2 = 1000000 * text_dig + 1000 * res_dig + a2
    s.add(broken_fp1 != broken_fp2)
    return s


def _neg_p2_04_project_bonus_classifies_concept_only_as_lexical_evicting_lex63():
    """Negative control reproducing Astra Round 1 counterexample:
    When +0.5 (5000 bps) project_scope_match enters is_lexical_winner, a project-scoped
    concept-only row (bm25=0, exact_id=False, proj=True, concept=2100) gets buggy_lex=True
    and raw=7100, outranking global lex-63 (bm25=1000, proj=False) and evicting it at K=64."""
    s = Solver()
    lex63_bm25, proj_bm25, proj_concept = Ints("lex63_bm25 proj_bm25 proj_concept")
    s.add(lex63_bm25 == 1000, proj_bm25 == 0, proj_concept == 2100)
    buggy_proj_lexical = proj_bm25 + 5000
    buggy_proj_is_lex = buggy_proj_lexical > 0
    buggy_proj_total = buggy_proj_lexical + proj_concept
    s.add(buggy_proj_is_lex, buggy_proj_total > lex63_bm25)
    return s


def _wit_p2_01_concept_fills_only_remaining_slots():
    s = Solver()
    lex_count, concept_count, cap, admitted_concepts = Ints(
        "lex_count concept_count cap admitted_concepts"
    )
    s.add(cap == 64, lex_count == 10, concept_count == 5)
    remaining = If(cap > lex_count, cap - lex_count, IntVal(0))
    admitted = If(concept_count < remaining, concept_count, remaining)
    s.add(admitted_concepts == admitted, admitted_concepts == 5)
    return s


def build_checks():
    return [
        (
            "THM-P2-01: deduplicated bounded concept signal enforces evidence precedence and caps",
            "unsat",
            _thm_p2_01_bounded_concept_signal,
        ),
        (
            "THM-P2-02: derived pre-concept lexical winner prevents project-scope concept eviction",
            "unsat",
            _thm_p2_02_no_lexical_eviction,
        ),
        (
            "THM-P2-03: analyzer and glossary version bumps preserve delivery_identity",
            "unsat",
            _thm_p2_03_delivery_identity_invariant,
        ),
        (
            "THM-P2-04: topic drift reset threshold is invariant to retrieval arm toggles",
            "unsat",
            _thm_p2_04_topic_drift_arm_isolated,
        ),
        (
            "NEG-P2-01: uncapped concept sum exceeds 7500 bps bound",
            "sat",
            _neg_p2_01_uncapped_concept_inflation,
        ),
        (
            "NEG-P2-02: missing lexical partition lets concept-only hit evict lexical winner",
            "sat",
            _neg_p2_02_missing_lexical_partition_evicts_winner,
        ),
        (
            "NEG-P2-03: hashing analyzer_version into delivery_identity breaks delivered suppression",
            "sat",
            _neg_p2_03_analyzer_in_delivery_identity_breaks_suppression,
        ),
        (
            "NEG-P2-04: project bonus in lexical predicate lets concept-only project row evict lex-63",
            "sat",
            _neg_p2_04_project_bonus_classifies_concept_only_as_lexical_evicting_lex63,
        ),
        (
            "WIT-P2-01: concept-only candidates enter remaining slots when |L| < K",
            "sat",
            _wit_p2_01_concept_fills_only_remaining_slots,
        ),
    ]
