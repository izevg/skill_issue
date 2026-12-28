"""Z3py proofs and negative counterexample controls for THM-ACT-01..06."""

from dataclasses import dataclass
import unicodedata

from z3 import (
    And,
    Array,
    ArraySort,
    Bool,
    BoolSort,
    Const,
    Exists,
    ForAll,
    If,
    Int,
    IntSort,
    Ints,
    IntVal,
    K,
    Not,
    Or,
    Select,
    Solver,
    Store,
)

HEADER_TEXT = "Relevant skills:\n"
FOOTER_TEXT = "Load with load_skill(skill_id).\n"
COMPACT_TEMPLATE = 'Load with load_skill("").\n'
HEADER_BYTES = len(HEADER_TEXT.encode("utf-8"))
FOOTER_BYTES = len(FOOTER_TEXT.encode("utf-8"))
FULL_WRAP_BYTES = HEADER_BYTES + FOOTER_BYTES
COMPACT_WRAP_BYTES = len(COMPACT_TEMPLATE.encode("utf-8"))


@dataclass(frozen=True)
class Thresholds:
    req_exit: object
    req_enter: object
    opt_exit: object
    opt_enter: object
    max_req: object
    max_opt: object
    max_tok: object


@dataclass(frozen=True)
class Candidate:
    ema: object
    prev_req: object
    prev_opt: object
    reset: object
    pinned: object
    eligible: object
    sentinel_ok: object
    required_bytes: object
    optional_bytes: object
    id_bytes: object


def _escape_frame_text(text):
    out = []
    for ch in text:
        code = ord(ch)
        if ch == "\n":
            out.append("\\n")
        elif ch == "\r":
            out.append("\\r")
        elif ch == "\t":
            out.append("\\t")
        elif unicodedata.category(ch) == "Cc":
            out.append(f"\\u{code:04x}")
        else:
            out.append(ch)
    return "".join(out)


def _render_item_line(tier, skill_id, name):
    line = f"- {tier}: {_escape_frame_text(skill_id)} — {_escape_frame_text(name)}\n"
    return line.encode("utf-8")


def _render_frame(lines):
    return HEADER_TEXT.encode("utf-8") + b"".join(lines) + FOOTER_TEXT.encode("utf-8")


def _ceil_div4(expr):
    return (expr + 3) / 4


def _ema_step(alpha, score, prev):
    return (alpha * score + (10000 - alpha) * prev + 5000) / 10000


def _valid_thresholds(solver):
    req_exit, req_enter, opt_exit, opt_enter = Ints(
        "req_exit req_enter opt_exit opt_enter"
    )
    alpha, drift_reset, max_req, max_opt, max_tok = Ints(
        "alpha drift_reset max_req max_opt max_tok"
    )
    solver.add(
        0 <= req_exit,
        req_exit <= req_enter,
        req_enter <= 10000,
        0 <= opt_exit,
        opt_exit <= opt_enter,
        opt_enter <= 10000,
        opt_enter <= req_enter,
        opt_exit <= req_exit,
        1 <= alpha,
        alpha <= 10000,
        0 <= drift_reset,
        drift_reset <= 10000,
        max_req >= 0,
        max_opt >= 0,
        max_tok >= 0,
    )
    return Thresholds(req_exit, req_enter, opt_exit, opt_enter, max_req, max_opt, max_tok)


def _emit_mode(req_n, opt_n, line_sum, id_bytes, max_tok, wrap_bytes=FULL_WRAP_BYTES):
    return If(
        And(req_n == 0, opt_n == 0),
        0,
        If(
            _ceil_div4(wrap_bytes + line_sum) <= max_tok,
            1,
            If(
                And(
                    req_n == 1,
                    opt_n == 0,
                    _ceil_div4(COMPACT_WRAP_BYTES + id_bytes) <= max_tok,
                ),
                2,
                0,
            ),
        ),
    )


def _count(members):
    return sum(If(member, 1, 0) for member in members)


def _thresholds(thr, cand):
    req = If(And(cand.prev_req, Not(cand.reset)), thr.req_exit, thr.req_enter)
    opt = If(And(Or(cand.prev_req, cand.prev_opt), Not(cand.reset)), thr.opt_exit, thr.opt_enter)
    return req, opt


def _partition(thr, candidates, rel, premature_global_floor=False):
    required, optional = [], []
    for index, cand in enumerate(candidates):
        req, opt = _thresholds(thr, cand)
        gate = And(cand.eligible, cand.sentinel_ok)
        if premature_global_floor:
            gate = And(gate, cand.ema >= thr.opt_enter)
        conflict = Or(*(And(taken, _conflicts_sym(rel, index, prior))
                        for prior, taken in enumerate(required)))
        take = And(gate, _count(required) < thr.max_req,
                   Or(cand.pinned, cand.ema >= req), Not(conflict))
        required.append(take)
        optional.append(And(gate, Not(take), _count(optional) < thr.max_opt, cand.ema >= opt))
    return required, optional


def _pop_tail(members, drop):
    return [And(member, Or(Not(drop), Or(*members[index + 1:])))
            for index, member in enumerate(members)]


def _line_sum(candidates, required, optional):
    return sum(If(r, cand.required_bytes, 0) + If(o, cand.optional_bytes, 0)
               for cand, r, o in zip(candidates, required, optional))


def _trim_overflow(candidates, required, optional, budget):
    for _ in candidates:
        overflow = _ceil_div4(FULL_WRAP_BYTES + _line_sum(candidates, required, optional)) > budget
        required = _pop_tail(required, And(overflow, _count(optional) == 0, _count(required) > 1))
        optional = _pop_tail(optional, overflow)
    return required, optional


def _select_frame(thr, candidates, rel, premature_global_floor=False):
    required, optional = _partition(thr, candidates, rel, premature_global_floor)
    required, optional = _trim_overflow(candidates, required, optional, thr.max_tok)
    line_sum = _line_sum(candidates, required, optional)
    id_bytes = sum(If(r, cand.id_bytes, 0) for cand, r in zip(candidates, required))
    mode = _emit_mode(_count(required), _count(optional), line_sum, id_bytes, thr.max_tok)
    return mode, [And(mode != 0, r) for r in required], [And(mode == 1, o) for o in optional]


def _symbolic_candidate(solver, index):
    ema = Int(f"ema_{index}")
    req_bytes, opt_bytes, id_bytes = (Int(f"{field}_{index}") for field in ("req", "opt", "id"))
    flags = (Bool(f"{flag}_{index}") for flag in ("prev_req", "prev_opt", "reset", "pinned", "eligible", "sentinel"))
    solver.add(0 <= ema, ema <= 10000, req_bytes >= 0, opt_bytes >= 0, id_bytes >= 0)
    return Candidate(ema, *flags, req_bytes, opt_bytes, id_bytes)


def _candidate(ema, *, prev_opt=False, eligible=True, sentinel=True):
    return Candidate(IntVal(ema), False, prev_opt, False, False, eligible, sentinel, 20, 20, 1)


def _empty_conflicts():
    return K(IntSort(), K(IntSort(), False))


def _thm_act_01_caps():
    s = Solver()
    r, o, max_r, max_o = Ints("r o max_r max_o")
    elig, meets_req, meets_opt, no_conflict = (
        Bool("elig"),
        Bool("meets_req"),
        Bool("meets_opt"),
        Bool("no_conflict"),
    )
    s.add(max_r >= 0, max_o >= 0, r >= 0, r <= max_r, o >= 0, o <= max_o)
    take_r = And(elig, meets_req, no_conflict, r < max_r)
    r_next = If(take_r, r + 1, r)
    spill_to_opt = And(elig, Not(take_r), meets_opt, o < max_o)
    o_next = If(spill_to_opt, o + 1, o)
    s.add(
        Or(
            r_next < 0,
            r_next > max_r,
            o_next < 0,
            o_next > max_o,
            And(elig, meets_req, r >= max_r, meets_opt, o < max_o, o_next != o + 1),
        )
    )
    return s


def _neg_act_01_missing_cap_guard():
    s = Solver()
    r, o, max_r, max_o = Ints("r o max_r max_o")
    elig, meets_opt = Bool("elig"), Bool("meets_opt")
    s.add(max_r == 3, r == 3, max_o == 3, o == 3, elig, meets_opt)
    o_next = If(And(elig, meets_opt), o + 1, o)
    s.add(o_next > max_o)
    return s


def _deadband_frame(premature_global_floor=False):
    thresholds = Thresholds(5000, 6500, 2500, 3500, 3, 3, 18)
    candidates = [_candidate(3000, prev_opt=True), _candidate(2900, prev_opt=True)]
    return _select_frame(thresholds, candidates, _empty_conflicts(), premature_global_floor)


def _packing_fixtures():
    mode, required, optional = _deadband_frame()
    # The middle candidate conflicts in only one direction and is routed to Optional.
    empty = _empty_conflicts()
    forward = Store(empty, 0, Store(Select(empty, 0), 1, True))
    reverse = Store(empty, 1, Store(Select(empty, 1), 0, True))
    candidates = [_candidate(8000), _candidate(7500), _candidate(7000)]
    roomy = Thresholds(5000, 6500, 2500, 3500, 3, 3, 28)
    tight = Thresholds(5000, 6500, 2500, 3500, 3, 3, 18)
    single = Thresholds(5000, 6500, 2500, 3500, 3, 3, 7)
    packed = [_select_frame(roomy, candidates, rel) for rel in (forward, reverse)]
    small_mode, small_req, small_opt = _select_frame(tight, candidates, reverse)
    compact_mode, compact_req, compact_opt = _select_frame(single, candidates, reverse)
    return And(
        mode == 1, _count(required) == 0, optional[0], Not(optional[1]),
        *(And(m == 1, r[0], Not(r[1]), r[2], o[1]) for m, r, o in packed),
        small_mode == 1, small_req[0], _count(small_req) == 1, _count(small_opt) == 0,
        compact_mode == 2, compact_req[0], _count(compact_req) == 1, _count(compact_opt) == 0,
    )


def _thm_act_02_abstention():
    s = Solver()
    thresholds = _valid_thresholds(s)
    candidates = [_symbolic_candidate(s, index) for index in range(3)]
    rel = Array("partition_conflicts", IntSort(), ArraySort(IntSort(), BoolSort()))
    mode, required, optional = _select_frame(thresholds, candidates, rel)
    gate_violations = [And(Or(r, o), Not(And(cand.eligible, cand.sentinel_ok)))
                       for cand, r, o in zip(candidates, required, optional)]
    conflict_violations = [And(r, required[j], Or(Select(Select(rel, i), j), Select(Select(rel, j), i)))
                           for i, r in enumerate(required) for j in range(i)]
    s.add(Or(
        (mode == 0) != And(_count(required) == 0, _count(optional) == 0),
        *gate_violations, *conflict_violations, Not(_packing_fixtures()),
    ))
    return s


def _neg_act_02_premature_global_floor():
    s = Solver()
    mode, _, optional = _deadband_frame()
    buggy_mode, _, buggy_opt = _deadband_frame(premature_global_floor=True)
    s.add(mode == 1, optional[0], buggy_mode == 0, _count(buggy_opt) == 0)
    return s


def _thm_act_03_deadband():
    s = Solver()
    thr = _valid_thresholds(s)
    ema = Int("ema")
    prev_req, pinned = Bool("prev_req"), Bool("pinned")
    s.add(thr.req_exit < thr.req_enter, thr.req_exit <= ema, ema < thr.req_enter)
    eff_req = If(prev_req, thr.req_exit, thr.req_enter)
    enters_req = Or(pinned, ema >= eff_req)
    s.add(
        Or(
            And(prev_req, Not(enters_req)),
            And(Not(prev_req), Not(pinned), enters_req),
        )
    )
    return s


def _neg_act_03_no_hysteresis():
    s = Solver()
    thr = _valid_thresholds(s)
    ema = Int("ema")
    prev_req = Bool("prev_req")
    s.add(thr.req_exit == 5000, thr.req_enter == 6500, prev_req)
    s.add(thr.req_exit <= ema, ema < thr.req_enter)
    s.add(Not(ema >= thr.req_enter))
    return s


def _thm_act_04_ema_bounds():
    s = Solver()
    alpha, score, prev = Ints("alpha score prev")
    s.add(0 <= alpha, alpha <= 10000, 0 <= score, score <= 10000, 0 <= prev, prev <= 10000)
    ema = _ema_step(alpha, score, prev)
    s.add(Or(ema < 0, ema > 10000, And(score == prev, ema != score)))
    return s


def _neg_act_04_broken_weights():
    s = Solver()
    alpha, score, prev = Ints("alpha score prev")
    s.add(1 <= alpha, alpha <= 10000, 0 <= score, score <= 10000, 0 <= prev, prev <= 10000)
    broken = (alpha * score + alpha * prev + 5000) / 10000
    s.add(broken > 10000)
    return s


def _conflicts_sym(rel, a, b):
    return Or(Select(Select(rel, a), b), Select(Select(rel, b), a))


def _conflict_free(acc, rel):
    a, b = Ints("cf_a cf_b")
    return ForAll(
        [a, b],
        If(And(a != b, Select(acc, a), Select(acc, b)), Not(_conflicts_sym(rel, a, b)), True),
    )


def _thm_act_05_inductive_conflicts():
    s = Solver()
    rel = Const("rel", ArraySort(IntSort(), ArraySort(IntSort(), BoolSort())))
    accepted = Const("accepted", ArraySort(IntSort(), BoolSort()))
    cand, r = Ints("cand r_idx")
    empty = K(IntSort(), False)
    base_ok = _conflict_free(empty, rel)
    insert_ok = Not(Exists([r], And(Select(accepted, r), _conflicts_sym(rel, r, cand))))
    next_set = If(insert_ok, Store(accepted, cand, True), accepted)
    s.add(Or(Not(base_ok), And(_conflict_free(accepted, rel), Not(_conflict_free(next_set, rel)))))
    return s


def _neg_act_05_asymmetric_conflict():
    s = Solver()
    rel = Const("rel", ArraySort(IntSort(), ArraySort(IntSort(), BoolSort())))
    accepted = Const("accepted", ArraySort(IntSort(), BoolSort()))
    cand, r = Ints("cand r_idx")
    s.add(_conflict_free(accepted, rel))
    buggy_insert = Not(Exists([r], And(Select(accepted, r), Select(Select(rel, r), cand))))
    next_set = If(buggy_insert, Store(accepted, cand, True), accepted)
    s.add(buggy_insert, Not(_conflict_free(next_set, rel)))
    return s


def _thm_act_06_token_budget():
    s = Solver()
    req_n, opt_n, line_sum, id_bytes, max_tok = Ints(
        "req_n opt_n line_sum id_bytes max_tok"
    )
    s.add(req_n >= 0, opt_n >= 0, line_sum >= 0, id_bytes >= 0, max_tok >= 0)
    mode = _emit_mode(req_n, opt_n, line_sum, id_bytes, max_tok)
    emitted = If(
        mode == 1,
        FULL_WRAP_BYTES + line_sum,
        If(mode == 2, COMPACT_WRAP_BYTES + id_bytes, 0),
    )
    s.add(
        Or(
            And(emitted > 0, _ceil_div4(emitted) > max_tok),
            And(mode == 0, emitted != 0),
            And(req_n == 0, opt_n == 0, emitted != 0),
        )
    )
    return s


def _optional_frame_boundary(name, expected_bytes, tokens):
    line = _render_item_line("Optional", "a", name)
    frame = _render_frame([line])
    line_bytes = IntVal(len(line))
    return And(
        IntVal(len(frame)) == expected_bytes,
        _emit_mode(0, 1, line_bytes, IntVal(1), tokens - 1) == 0,
        _emit_mode(0, 1, line_bytes, IntVal(1), tokens) == 1,
    )


def _thm_act_06_utf8_edge_fixture():
    s = Solver()
    controls = "".join(chr(code) for code in (*range(32), *range(127, 160)))
    escaped = _escape_frame_text(controls)
    s.add(Not(And(
        IntVal(HEADER_BYTES) == 17,
        IntVal(FOOTER_BYTES) == 32,
        _optional_frame_boundary("b", 69, 18),
        _optional_frame_boundary("b\u0085c", 76, 19),
        _escape_frame_text("b\u0085c") == r"b\u0085c",
        _render_item_line("Optional", "a", "b\nc") == b"- Optional: a \xe2\x80\x94 b\\nc\n",
        all(ord(ch) >= 32 and not 127 <= ord(ch) <= 159 for ch in escaped),
    )))
    return s


def _neg_act_06_wrapper_undercount():
    s = Solver()
    item_bytes = IntVal(len(_render_item_line("Optional", "a", "b")))
    max_tok, buggy_tokens, actual_tokens = Ints("max_tok buggy_tokens actual_tokens")
    s.add(max_tok == 17)
    buggy_mode = _emit_mode(IntVal(0), IntVal(1), item_bytes, IntVal(1), max_tok, wrap_bytes=48)
    s.add(buggy_tokens == _ceil_div4(48 + item_bytes))
    s.add(actual_tokens == _ceil_div4(FULL_WRAP_BYTES + item_bytes))
    s.add(buggy_mode == 1, actual_tokens > max_tok)
    return s


def build_checks():
    theorems = {
        "THM-ACT-01: coupled required/optional caps": _thm_act_01_caps,
        "THM-ACT-02: unified partition post-hysteresis abstention": _thm_act_02_abstention,
        "THM-ACT-03: deadband hysteresis stability": _thm_act_03_deadband,
        "THM-ACT-04: integer EMA boundedness": _thm_act_04_ema_bounds,
        "THM-ACT-05: inductive symmetric conflict exclusion": _thm_act_05_inductive_conflicts,
        "THM-ACT-06: exact rendered token budget": _thm_act_06_token_budget,
        "THM-ACT-06b: 69-byte UTF-8 wrapper & escape edge": _thm_act_06_utf8_edge_fixture,
    }
    controls = {
        "NEG-ACT-01: missing cap guard witness": _neg_act_01_missing_cap_guard,
        "NEG-ACT-02: premature global floor kill witness": _neg_act_02_premature_global_floor,
        "NEG-ACT-03: missing hysteresis drops Required": _neg_act_03_no_hysteresis,
        "NEG-ACT-04: broken EMA weights overflow": _neg_act_04_broken_weights,
        "NEG-ACT-05: asymmetric conflict breaks induction": _neg_act_05_asymmetric_conflict,
        "NEG-ACT-06: 48-byte wrapper undercount at 17 tokens": _neg_act_06_wrapper_undercount,
    }
    return [(k, "unsat", fn) for k, fn in theorems.items()] + [
        (k, "sat", fn) for k, fn in controls.items()
    ]
