"""Z3py proofs, quantization fixtures, and negative controls for THM-RANK-02/04."""

from fractions import Fraction
import math

from z3 import And, Float64, FPVal, If, Ints, IntVal, Not, Or, Solver, fpIsZero


def _clamp_rat(num, den):
    return If(num < 0, 0, If(num > den, den, num))


def _quantize_rat(num, den):
    return (20000 * _clamp_rat(num, den) + den) / (2 * den)


def _rank_lt(a, b):
    s1, sc1, sk1 = a
    s2, sc2, sk2 = b
    return Or(s1 > s2, And(s1 == s2, Or(sc1 < sc2, And(sc1 == sc2, sk1 < sk2))))


def _same_key(a, b):
    return And(a[1] == b[1], a[2] == b[2])


def _thm_rank_02_total_order():
    s = Solver()
    a = Ints("s1 sc1 sk1")
    b = Ints("s2 sc2 sk2")
    c = Ints("s3 sc3 sk3")
    s.add(
        Or(
            _rank_lt(a, a),
            And(_rank_lt(a, b), _rank_lt(b, a)),
            And(_rank_lt(a, b), _rank_lt(b, c), Not(_rank_lt(a, c))),
            And(Not(_same_key(a, b)), Not(_rank_lt(a, b)), Not(_rank_lt(b, a))),
        )
    )
    return s


def _thm_rank_02_ieee754_signed_zero():
    s = Solver()
    x_pos = FPVal(0.0, Float64())
    x_neg = FPVal(-0.0, Float64())
    q_pos = If(fpIsZero(x_pos), IntVal(0), IntVal(1))
    q_neg = If(fpIsZero(x_neg), IntVal(0), IntVal(1))
    s.add(Or(q_pos != 0, q_neg != 0, q_pos != q_neg))
    return s


def _thm_rank_04_range_and_clamp():
    s = Solver()
    num, den = Ints("num den")
    s.add(den > 0)
    q = _quantize_rat(num, den)
    s.add(
        Or(
            q < 0,
            q > 10000,
            And(num <= 0, q != 0),
            And(num >= den, q != 10000),
        )
    )
    return s


def _thm_rank_04_monotonic():
    s = Solver()
    n1, d1, n2, d2 = Ints("n1 d1 n2 d2")
    s.add(d1 > 0, d2 > 0, n1 * d2 <= n2 * d1)
    s.add(_quantize_rat(n1, d1) > _quantize_rat(n2, d2))
    return s


def _correspondence_fixtures():
    below_tie = Fraction.from_float(math.nextafter(1.0 / 32.0, 0.0))
    above_tie = Fraction.from_float(math.nextafter(1.0 / 32.0, 1.0))
    neg_zero = Fraction.from_float(-0.0)
    pos_zero = Fraction.from_float(0.0)
    return [
        ("decimal 0.35005", Fraction(35005, 100000), 3501),
        ("decimal 0.350049999", Fraction(350049999, 1000000000), 3500),
        ("decimal 0.35015", Fraction(35015, 100000), 3502),
        ("decimal 0.00005", Fraction(5, 100000), 1),
        ("signed -0.0", neg_zero, 0),
        ("signed +0.0", pos_zero, 0),
        ("clamp -0.5", Fraction(-1, 2), 0),
        ("clamp -1e-9", Fraction(-1, 1000000000), 0),
        ("clamp 1.00001", Fraction(100001, 100000), 10000),
        ("clamp 1.5", Fraction(3, 2), 10000),
        ("binary tie 1/32", Fraction(1, 32), 313),
        ("nextafter(1/32, 0.0)", below_tie, 312),
        ("nextafter(1/32, 1.0)", above_tie, 313),
    ]


def _thm_rank_04_fixtures():
    s = Solver()
    mismatches = []
    for _, frac, expected in _correspondence_fixtures():
        got = _quantize_rat(IntVal(frac.numerator), IntVal(frac.denominator))
        mismatches.append(got != IntVal(expected))
    s.add(Or(*mismatches))
    return s


def _thm_rank_02_equal_score_scope_tie():
    s = Solver()
    # Same score (3500) and same skill_ord (7), distinct scopes (0 vs 1).
    a = (IntVal(3500), IntVal(0), IntVal(7))
    b = (IntVal(3500), IntVal(1), IntVal(7))
    s.add(Not(_rank_lt(a, b)))
    return s


def _neg_rank_04_half_to_even_differs():
    s = Solver()
    num, den = IntVal(35005), IntVal(100000)
    half_up_val, half_even_val = Ints("half_up_val half_even_val")
    half_up = _quantize_rat(num, den)
    # Banker's rounding (half-to-even) rounds 3500.5 to 3500 instead of 3501.
    scaled_int = (10000 * num) / den
    rem = (10000 * num) % den
    is_exact_half = 2 * rem == den
    half_even = If(
        is_exact_half,
        If(scaled_int % 2 == 0, scaled_int, scaled_int + 1),
        half_up,
    )
    s.add(half_up_val == half_up, half_even_val == half_even, half_up_val != half_even_val)
    return s


def _neg_rank_04_unclamped_overflow():
    s = Solver()
    num, den = Ints("num den")
    s.add(den > 0, num > den)
    # Bug: omits clamp_rat.
    unclamped = (20000 * num + den) / (2 * den)
    s.add(unclamped > 10000)
    return s


def _neg_rank_02_missing_scope_tiebreak():
    s = Solver()
    a = Ints("s1 sc1 sk1")
    b = Ints("s2 sc2 sk2")
    s.add(a[0] == b[0], a[1] != b[1], a[2] == b[2])
    # Bug: drops scope_ord from comparator.
    broken_lt_ab = Or(a[0] > b[0], And(a[0] == b[0], a[2] < b[2]))
    broken_lt_ba = Or(b[0] > a[0], And(b[0] == a[0], b[2] < a[2]))
    s.add(Not(broken_lt_ab), Not(broken_lt_ba))
    return s


def build_checks():
    return [
        ("THM-RANK-02: strict total order on scoped keys", "unsat", _thm_rank_02_total_order),
        ("THM-RANK-02: IEEE-754 signed zero maps to 0", "unsat", _thm_rank_02_ieee754_signed_zero),
        ("THM-RANK-02: equal-score cross-scope tiebreak", "unsat", _thm_rank_02_equal_score_scope_tie),
        ("THM-RANK-04: quantization range and clamp", "unsat", _thm_rank_04_range_and_clamp),
        ("THM-RANK-04: quantization monotonicity", "unsat", _thm_rank_04_monotonic),
        ("THM-RANK-04: exact decimal & IEEE-754 fixtures", "unsat", _thm_rank_04_fixtures),
        ("NEG-RANK-04: half-to-even differs at 0.35005", "sat", _neg_rank_04_half_to_even_differs),
        ("NEG-RANK-04: unclamped quantization exceeds 10000", "sat", _neg_rank_04_unclamped_overflow),
        ("NEG-RANK-02: missing scope tiebreak breaks totality", "sat", _neg_rank_02_missing_scope_tiebreak),
    ]
