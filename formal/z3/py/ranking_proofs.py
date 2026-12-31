"""Z3py proofs, quantization fixtures, and negative controls for THM-RANK-02/04/05."""

from fractions import Fraction
import math

from z3 import And, Float64, FPVal, If, Ints, IntVal, Not, Or, RealVal, Reals, Solver, fpIsZero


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


def _thm_rank_05_scoped_bm25_bounds_and_mono():
    """Fixed visible population V: BM25 TF saturation is in [0, k1+1), mono in tf, anti-mono in dl."""
    s = Solver()
    tf1, tf2, dl1, dl2, avgdl = Reals("tf1 tf2 dl1 dl2 avgdl")
    k1 = RealVal("1.2")
    b = RealVal("0.75")
    s.add(avgdl >= 1, dl1 >= 1, dl2 >= dl1, tf1 >= 0, tf2 >= tf1)

    def sat(tf, dl):
        denom = tf + k1 * (1 - b + b * dl / avgdl)
        return tf * (k1 + 1) / denom

    s1 = sat(tf1, dl1)
    s2 = sat(tf2, dl1)
    s_longer = sat(tf1, dl2)
    s.add(
        Or(
            s1 < 0,
            s1 >= k1 + 1,
            s2 < s1,
            s_longer > s1,
        )
    )
    return s


def _weighted_tf(fields):
    name, description, keywords, headings, body = fields
    return 8 * name + 3 * description + 5 * keywords + 4 * headings + body


def _occurrences(solver, row):
    fields = Ints(" ".join(f"{row}_{col}" for col in ("name", "desc", "kw", "head", "body")))
    solver.add(*(count >= 0 for count in fields))
    return _weighted_tf(fields)


def _thm_rank_05_winner_stats_and_idf_invariance():
    """Derive N_V, df_V, total_tokens_V from winner indicators and prove IDF & avgdl invariance."""
    s = Solver()
    # 4 candidate rows: r0, r1 visible active winners; r2 foreign-project; r3 lower-priority shadowed.
    v0, v1, v2, v3 = Ints("v0 v1 v2 v3")
    frequencies = [_occurrences(s, f"doc{i}") for i in range(4)]
    t0, t1, t2, t3 = [If(tf > 0, 1, 0) for tf in frequencies]
    l0, l1, l2, l3 = Ints("l0 l1 l2 l3")
    for ind in (v0, v1, v2, v3, t0, t1, t2, t3):
        s.add(Or(ind == 0, ind == 1))
    for length in (l0, l1, l2, l3):
        s.add(length >= 0)
    # Visible active winners have v=1; foreign/shadowed rows have v=0 even if they contain the term or tokens.
    s.add(v0 == 1, v1 == 1, v2 == 0, v3 == 0)
    # Base stats strictly over visible winners {0, 1}.
    n_base = v0 + v1
    df_base = v0 * t0 + v1 * t1
    tok_base = v0 * l0 + v1 * l1
    # Extended stats after adding foreign (r2) and shadowed (r3) rows, still gated by winner membership.
    n_ext = v0 + v1 + v2 + v3
    df_ext = v0 * t0 + v1 * t1 + v2 * t2 + v3 * t3
    tok_ext = v0 * l0 + v1 * l1 + v2 * l2 + v3 * l3
    s.add(df_base >= 1)

    n_b_r = RealVal(1) * n_base
    df_b_r = RealVal(1) * df_base
    n_e_r = RealVal(1) * n_ext
    df_e_r = RealVal(1) * df_ext
    idf_arg_base = (n_b_r - df_b_r + RealVal("0.5")) / (df_b_r + RealVal("0.5"))
    idf_arg_ext = (n_e_r - df_e_r + RealVal("0.5")) / (df_e_r + RealVal("0.5"))

    # Also verify strict anti-monotonicity of rational IDF argument in df_V for fixed N_V.
    n_fix, df_lo, df_hi = Reals("n_fix df_lo df_hi")
    s.add(n_fix >= 1, df_lo >= 1, df_hi > df_lo, df_hi <= n_fix)
    idf_lo = (n_fix - df_lo + RealVal("0.5")) / (df_lo + RealVal("0.5"))
    idf_hi = (n_fix - df_hi + RealVal("0.5")) / (df_hi + RealVal("0.5"))

    # Exact avgdl without per-doc floor inside the mean: for lengths [0, 6], mean is 3 (not 3.5).
    avg_base = (RealVal(1) * tok_base) / n_b_r
    avg_ext = (RealVal(1) * tok_ext) / n_e_r
    s.add(
        Or(
            n_ext != n_base,
            df_ext != df_base,
            tok_ext != tok_base,
            df_base > n_base,
            idf_arg_base <= 0,
            idf_arg_ext != idf_arg_base,
            avg_ext != avg_base,
            idf_hi >= idf_lo,
            And(l0 == 0, l1 == 6, avg_base != RealVal(3)),
        )
    )
    return s


def _log_bounds(x):
    """Bound ln(x) for 1 <= x <= 2 by the atanh series and a geometric tail."""
    z = (x - 1) / (x + 1)
    lower = 2 * sum(z**i / i for i in range(1, 33, 2))
    return lower, lower + 2 * z**33 / (33 * (1 - z * z))


def _fixture_mismatch(counts, stats, oracle):
    """Check the rational log argument, TF saturation and signed Rust score interval."""
    n, df, dl, avg = map(RealVal, stats)
    argument, saturation, score, exponent = oracle
    tf = _weighted_tf(counts)
    log_arg = 1 + (n - df + RealVal("0.5")) / (df + RealVal("0.5"))
    norm = RealVal("1.2") * (RealVal("0.25") + RealVal("0.75") * dl / avg)
    sat = tf * RealVal("2.2") / (tf + norm)
    # Range reduction: ln(44) = 5 ln(2) + ln(11/8).
    lo, hi = _log_bounds(RealVal(argument) / (2**exponent))
    lo2, hi2 = _log_bounds(RealVal(2))
    epsilon = RealVal("0.000000000001")
    return Or(
        tf != 8,
        log_arg != argument,
        sat != RealVal(saturation),
        -(hi + exponent * hi2) * sat < RealVal(score) - epsilon,
        -(lo + exponent * lo2) * sat > RealVal(score) + epsilon,
    )


def _thm_rank_05_bm25_correspondence_fixtures():
    """Same two signed oracles as domain/tests/retrieval/shortlist.rs."""
    s = Solver()
    # One name hit, or one description plus a heading also present in body.
    a = _fixture_mismatch(
        list(map(IntVal, (1, 0, 0, 0, 0))), (2, 1, 6, 3),
        (2, "176/101", "-1.207860433450994", 0),
    )
    b = _fixture_mismatch(
        list(map(IntVal, (0, 1, 0, 1, 1))), (65, 1, 24, 24),
        (44, "44/23", "-7.2393192996697175", 5),
    )
    # Independent one-hot oracles cover every column, including keywords.
    units = [[IntVal(int(i == j)) for i in range(5)] for j in range(5)]
    s.add(Or(a, b, *(_weighted_tf(row) != w for row, w in zip(units, (8, 3, 5, 4, 1)))))
    return s


def _neg_rank_05_global_idf_contamination():
    """Negative control: hidden rows in another project invert relative IDF of visible terms."""
    s = Solver()
    n_vis, df_a, df_b, h_rows = Reals("n_vis df_a df_b h_rows")
    # 65 visible rows: term a appears in 1 doc, term b in 64 docs -> a rarer than b in V.
    # Adding h_rows hidden rows containing term a makes (N_glob - df_a_glob)/(df_a_glob) smaller than b.
    s.add(n_vis == 65, df_a == 1, df_b == 64, h_rows == 100)
    vis_ratio_a = (n_vis - df_a + RealVal("0.5")) / (df_a + RealVal("0.5"))
    vis_ratio_b = (n_vis - df_b + RealVal("0.5")) / (df_b + RealVal("0.5"))
    glob_ratio_a = (n_vis + h_rows - (df_a + h_rows) + RealVal("0.5")) / (df_a + h_rows + RealVal("0.5"))
    glob_ratio_b = (n_vis + h_rows - df_b + RealVal("0.5")) / (df_b + RealVal("0.5"))
    s.add(vis_ratio_a > vis_ratio_b, glob_ratio_a < glob_ratio_b)
    return s


def build_checks():
    order = [
        ("THM-RANK-02: strict total order on scoped keys", _thm_rank_02_total_order),
        ("THM-RANK-02: IEEE-754 signed zero maps to 0", _thm_rank_02_ieee754_signed_zero),
        ("THM-RANK-02: equal-score cross-scope tiebreak", _thm_rank_02_equal_score_scope_tie),
    ]
    quantization = [
        ("THM-RANK-04: quantization range and clamp", _thm_rank_04_range_and_clamp),
        ("THM-RANK-04: quantization monotonicity", _thm_rank_04_monotonic),
        ("THM-RANK-04: exact decimal & IEEE-754 fixtures", _thm_rank_04_fixtures),
    ]
    scoped = [
        ("THM-RANK-05: scoped BM25 TF saturation bounds and monotonicity", _thm_rank_05_scoped_bm25_bounds_and_mono),
        ("THM-RANK-05: winner-derived N_V, df_V, avgdl_V and rational IDF invariance", _thm_rank_05_winner_stats_and_idf_invariance),
        ("THM-RANK-05: exact correspondence between rational IDF/TF and Rust BM25 fixtures", _thm_rank_05_bm25_correspondence_fixtures),
    ]
    controls = [
        ("NEG-RANK-04: half-to-even differs at 0.35005", _neg_rank_04_half_to_even_differs),
        ("NEG-RANK-04: unclamped quantization exceeds 10000", _neg_rank_04_unclamped_overflow),
        ("NEG-RANK-02: missing scope tiebreak breaks totality", _neg_rank_02_missing_scope_tiebreak),
        ("NEG-RANK-05: global IDF contamination inverts visible term rarity", _neg_rank_05_global_idf_contamination),
    ]
    proofs = [(name, "unsat", check) for name, check in order + quantization + scoped]
    return proofs + [(name, "sat", check) for name, check in controls]
