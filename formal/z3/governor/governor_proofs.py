"""Z3py proofs, negative controls, and reachability witnesses for InvocationGovernor."""

from dataclasses import dataclass, fields, replace

from z3 import And, Bool, Bools, BoolSort, Const, If, Int, Ints, IntSort, IntVal, Not, Or, Solver, TupleSort


PERMIT, permit, (committed, permit_ts, permit_id) = TupleSort("Permit", [BoolSort(), IntSort(), IntSort()])
PERMIT_LOG, permit_log, permit_slots = TupleSort("PermitLog", [PERMIT] * 4)
EMPTY_PERMIT = permit(False, 0, -1)
EMPTY_LOG = permit_log(*[EMPTY_PERMIT] * 4)
NEXT_POST, RETRY, FALLBACK = range(3)
RETRYABLE, UNSUPPORTED, THROTTLED = range(3)
SKIP_LOCAL, SERVE_CACHE, CALL_SCORER = 0, 1, 2
CACHE_FIELDS = (
    "schema_ver", "endpoint_key", "model_pin", "policy_rev", "scope_digest",
    "catalog_fp", "mode", "template_rev", "state_hash", "ordered_prompt_hash",
    "bodies_group_hash",
)


@dataclass(frozen=True)
class CacheKey:
    schema_ver: object
    endpoint_key: object
    model_pin: object
    policy_rev: object
    scope_digest: object
    catalog_fp: object
    mode: object
    template_rev: object
    state_hash: object
    ordered_prompt_hash: object
    bodies_group_hash: object


@dataclass(frozen=True)
class GovState:
    turn: object
    session: object
    minute: object
    next_permit: object
    permits: object


@dataclass(frozen=True)
class GovCaps:
    turn_cap: object
    session_cap: object
    minute_cap: object
    turn_fin: object
    session_fin: object
    minute_fin: object


@dataclass(frozen=True)
class GovRequest:
    now: object
    retry_until: object
    breaker_ok: object
    deadline: object
    phase_posts: object
    phase_allowed: object


@dataclass(frozen=True)
class Followup:
    kind: object
    response: object
    items: object
    cooldown: object
    retry_after: object


def _make_ints(cls, prefix):
    return cls(*Ints(" ".join(f"{prefix}_{f.name}" for f in fields(cls))))


def _keys_equal(req, ent, omitted=()):
    return And(*[getattr(req, k) == getattr(ent, k) for k in CACHE_FIELDS if k not in omitted])


def _ceil_div(n, d):
    return (n + d - 1) / d


def _max_expr(a, b):
    return If(a >= b, a, b)


def _gov_minute_count(log, now):
    live = (
        And(committed(p), permit_ts(p) > now - 60000, permit_ts(p) <= now)
        for p in (slot(log) for slot in permit_slots)
    )
    return sum(If(active, 1, 0) for active in live)


def _gov_initial():
    turn, session, next_id = Ints("turn session next_id")
    seeds = Const("prior_first", PERMIT), Const("prior_second", PERMIT)
    log = permit_log(*seeds, EMPTY_PERMIT, EMPTY_PERMIT)
    return GovState(turn, session, 0, next_id, log), seeds


def _gov_sample(c, now):
    return replace(c, minute=_gov_minute_count(c.permits, now))


def _gov_room(c, caps, posts):
    return And(
        Or(Not(caps.turn_fin), c.turn + posts <= caps.turn_cap),
        Or(Not(caps.session_fin), c.session + posts <= caps.session_cap),
        Or(Not(caps.minute_fin), c.minute + posts <= caps.minute_cap),
    )


def _gov_step(c, caps, req):
    ok = And(
        req.phase_allowed, req.phase_posts >= 1, _gov_room(c, caps, req.phase_posts),
        req.breaker_ok, req.now >= req.retry_until, req.now <= req.deadline,
    )
    debit = If(ok, 1, 0)
    record = permit(True, req.now, c.next_permit)
    # The two-attempt trace starts with two empty slots, so neither append evicts a record.
    appended = permit_log(record, *(slot(c.permits) for slot in permit_slots[:3]))
    after = GovState(
        c.turn + debit, c.session + debit, c.minute + debit, c.next_permit + debit,
        If(ok, appended, c.permits),
    )
    return after, ok, If(ok, c.next_permit, -1)


def _retry_update(stored, now, cooldown, retry_after):
    return _max_expr(stored, _max_expr(now + cooldown, retry_after))


def _followup_request(first, followup, granted, now, breaker_ok):
    throttled = followup.response == THROTTLED
    allowed = Or(
        followup.kind == NEXT_POST,
        And(granted, followup.kind == RETRY, Or(followup.response == RETRYABLE, throttled)),
        And(granted, followup.kind == FALLBACK, followup.response == UNSUPPORTED),
    )
    posts = If(
        followup.kind == NEXT_POST, 1,
        If(followup.kind == RETRY, _ceil_div(followup.items, 64), _ceil_div(followup.items, 15)),
    )
    retry_until = If(
        And(granted, throttled),
        _retry_update(first.retry_until, first.now, followup.cooldown, followup.retry_after),
        first.retry_until,
    )
    return GovRequest(now, retry_until, breaker_ok, first.deadline, posts, allowed)


def _decide(flags, clock, req, ent):
    skip_local, auth, valid, delivered_b = flags
    now, created, ttl = clock
    fresh = And(now - created >= 0, now - created < ttl)
    hit = And(auth, valid, fresh, _keys_equal(req, ent))
    kind = If(skip_local, SKIP_LOCAL, If(hit, SERVE_CACHE, CALL_SCORER))
    debit = If(kind == CALL_SCORER, 1, 0)
    return kind, debit, delivered_b


def _reference_minute(records, now):
    return sum(If(And(live, now - ts >= 0, now - ts < 60000), 1, 0) for live, ts in records)


def _admission_violation(c, caps, req, minute, outcome):
    after, granted, pid = outcome
    allowed = And(
        req.phase_allowed, req.phase_posts > 0, Not(req.now < req.retry_until),
        req.breaker_ok, Not(req.now > req.deadline),
        Or(Not(caps.turn_fin), caps.turn_cap - c.turn >= req.phase_posts),
        Or(Not(caps.session_fin), caps.session_cap - c.session >= req.phase_posts),
        Or(Not(caps.minute_fin), caps.minute_cap - minute >= req.phase_posts),
    )
    delta = If(allowed, 1, 0)
    previous = [slot(c.permits) for slot in permit_slots]
    return Or(
        c.minute != minute, granted != allowed, pid != If(allowed, c.next_permit, -1),
        after.turn != c.turn + delta, after.session != c.session + delta,
        after.minute != c.minute + delta, after.next_permit != c.next_permit + delta,
        And(Not(allowed), after.permits != c.permits),
        And(allowed, Or(
            permit_slots[0](after.permits) != permit(True, req.now, c.next_permit),
            *[slot(after.permits) != prior for slot, prior in zip(permit_slots[1:], previous)],
        )),
    )


def _followup_violation(first, followup, granted, req):
    ordinary, retry, fallback = (followup.kind == kind for kind in (NEXT_POST, RETRY, FALLBACK))
    throttled = followup.response == THROTTLED
    retry_ready = Or(followup.response == RETRYABLE, throttled)
    spec_allowed = Or(ordinary, And(granted, Or(
        And(retry, retry_ready), And(fallback, followup.response == UNSUPPORTED),
    )))
    n = followup.items
    cooling = And(granted, throttled)
    return Or(
        req.phase_allowed != spec_allowed, req.deadline != first.deadline,
        And(ordinary, req.phase_posts != 1),
        And(retry, Or((req.phase_posts - 1) * 64 >= n, req.phase_posts * 64 < n)),
        And(fallback, Or((req.phase_posts - 1) * 15 >= n, req.phase_posts * 15 < n)),
        And(Not(cooling), req.retry_until != first.retry_until),
        And(cooling, _embargo_violation(
            req.retry_until, first.retry_until, first.now + followup.cooldown, followup.retry_after,
        )),
    )


def _embargo_violation(actual, stored, cooling_end, retry_after):
    return Or(
        actual < stored, actual < cooling_end, actual < retry_after,
        Not(Or(actual == stored, actual == cooling_end, actual == retry_after)),
    )


def _trace_cap_violation(c0, c2, caps, no_future):
    return Or(
        And(caps.turn_fin, c2.turn > _max_expr(c0.turn, caps.turn_cap)),
        And(caps.session_fin, c2.session > _max_expr(c0.session, caps.session_cap)),
        And(caps.minute_fin, no_future, c2.minute > _max_expr(c0.minute, caps.minute_cap)),
    )


def _thm_gov_01a_debit():
    s = Solver()
    initial, seeds = _gov_initial()
    clock1, clock2, retry_until, deadline = Ints("now1 now2 retry_until deadline")
    breaker1, breaker2 = Bools("breaker1 breaker2")
    caps = GovCaps(*Ints("tcap scap mcap"), *Bools("tfin sfin mfin"))
    followup = _make_ints(Followup, "followup")
    first = GovRequest(clock1, retry_until, breaker1, deadline, 1, True)
    c0 = _gov_sample(initial, clock1)
    r1 = _gov_step(c0, caps, first)
    after1, g1, pid1 = r1
    second = _followup_request(first, followup, g1, clock2, breaker2)
    c1 = _gov_sample(after1, clock2)
    r2 = _gov_step(c1, caps, second)
    c2, g2, pid2 = r2
    records = [(committed(p), permit_ts(p)) for p in seeds]
    minute0 = _reference_minute(records, clock1)
    minute1 = _reference_minute([*records, (g1, clock1)], clock2)
    no_future = And(*[Or(Not(live), ts <= clock1) for live, ts in records])
    s.add(
        initial.turn >= 0, initial.session >= 0, initial.next_permit >= 0, clock2 >= clock1,
        followup.kind >= NEXT_POST, followup.kind <= FALLBACK,
        followup.items >= 1, followup.items <= 128, followup.cooldown >= 0, followup.retry_after >= 0,
        *[Or(Not(committed(p)), permit_id(p) < initial.next_permit) for p in seeds],
        Or(
            _admission_violation(c0, caps, first, minute0, r1),
            _admission_violation(c1, caps, second, minute1, r2),
            _followup_violation(first, followup, g1, second),
            second.now != clock2, second.breaker_ok != breaker2,
            And(g1, g2, pid1 == pid2),
            And(clock1 == clock2, c1.minute != after1.minute),
            c2.minute != _reference_minute([*records, (g1, clock1), (g2, clock2)], clock2),
            c2.minute != _gov_minute_count(c2.permits, clock2),
            _trace_cap_violation(c0, c2, caps, no_future),
        ),
    )
    return s


def _thm_gov_01b_ceiling():
    s = Solver()
    n = Int("n")
    p, c = _ceil_div(n, 64), _ceil_div(n, 15)
    p64, c64 = _ceil_div(IntVal(64), 64), _ceil_div(IntVal(64), 15)
    p128, c128 = _ceil_div(IntVal(128), 64), _ceil_div(IntVal(128), 15)
    s.add(Or(
        And(n >= 1, n <= 128, Or((p - 1) * 64 >= n, n > p * 64, (c - 1) * 15 >= n, n > c * 15, p + c > 11)),
        And(n >= 1, n <= 64, p + c > 6),
        p64 + c64 != 6, p128 + c128 != 11,
    ))
    return s


def _thm_gov_01c_monotone_retry():
    s = Solver()
    stored, now, cooldown, retry_after = Ints("stored now cooldown retry_after")
    s.add(cooldown >= 0, retry_after >= 0)
    updated = _retry_update(stored, now, cooldown, retry_after)
    s.add(_embargo_violation(updated, stored, now + cooldown, retry_after))
    return s


def _thm_gov_02_cache():
    s = Solver()
    skip_local, auth, valid, delivered_b = Bools("skip_local auth valid delivered_b")
    now, created, ttl = Ints("now created ttl")
    req, ent = _make_ints(CacheKey, "req"), _make_ints(CacheKey, "ent")
    kind, debit, delivered_a = _decide(
        (skip_local, auth, valid, delivered_b), (now, created, ttl), req, ent
    )
    spec_fields = And(
        req.schema_ver == ent.schema_ver, req.endpoint_key == ent.endpoint_key,
        req.model_pin == ent.model_pin, req.policy_rev == ent.policy_rev,
        req.scope_digest == ent.scope_digest, req.catalog_fp == ent.catalog_fp,
        req.mode == ent.mode, req.template_rev == ent.template_rev,
        req.state_hash == ent.state_hash, req.ordered_prompt_hash == ent.ordered_prompt_hash,
        req.bodies_group_hash == ent.bodies_group_hash,
    )
    spec_hit = And(Not(skip_local), auth, valid, now >= created, now < created + ttl, spec_fields)
    spec_call = And(Not(skip_local), Not(spec_hit))
    s.add(Or(
        (kind == SKIP_LOCAL) != skip_local,
        (kind == SERVE_CACHE) != spec_hit,
        (kind == CALL_SCORER) != spec_call,
        debit != If(spec_call, 1, 0),
        delivered_a != delivered_b,
    ))
    return s


def _neg_gov_01a_stale_race():
    s = Solver()
    u, a, b, cap = Ints("u a b cap")
    grant = lambda used, cost: If(used + cost <= cap, cost, 0)
    v = u + grant(u, a)
    s.add(u >= 0, u <= cap, cap >= 1, a > 0, b > 0, v + grant(u, b) > cap)
    return s


def _neg_gov_01b_missing_embargo():
    s = Solver()
    now, retry_until = Ints("now retry_until")
    empty = GovState(0, 0, 0, 0, EMPTY_LOG)
    caps = GovCaps(1, 1, 1, True, True, True)
    broken = GovRequest(now, now, True, now, 1, True)
    _, granted, _ = _gov_step(_gov_sample(empty, now), caps, broken)
    s.add(now < retry_until, granted)
    return s


def _neg_gov_01c_drop_cooldown():
    s = Solver()
    stored, now, cooldown, retry_after = Ints("stored now cooldown retry_after")
    broken = _max_expr(stored, retry_after)
    s.add(cooldown > 0, now + cooldown > stored, now + cooldown > retry_after, broken < now + cooldown)
    return s


def _neg_gov_01d_drop_retry_after():
    s = Solver()
    stored, now, cooldown, retry_after = Ints("stored now cooldown retry_after")
    broken = _max_expr(stored, now + cooldown)
    s.add(cooldown >= 0, retry_after > stored, retry_after > now + cooldown, broken < retry_after)
    return s


def _neg_gov_02a_non_strict_ttl():
    s = Solver()
    now, created, ttl = Ints("now created ttl")
    s.add(ttl > 0, now - created == ttl, now - created <= ttl, Not(now - created < ttl))
    return s


def _neg_gov_02b_omitted_key_fields():
    s = Solver()
    req, ent = _make_ints(CacheKey, "req"), _make_ints(CacheKey, "ent")
    broken = _keys_equal(req, ent, omitted=("policy_rev", "bodies_group_hash"))
    s.add(broken, Not(_keys_equal(req, ent)))
    return s


def _followup_example(kind, response, at, items):
    empty = GovState(0, 0, 0, 0, EMPTY_LOG)
    caps = GovCaps(3, 3, 3, True, True, True)
    first = GovRequest(0, 0, True, 10, 1, True)
    c1, g1, _ = _gov_step(_gov_sample(empty, first.now), caps, first)
    phase = Followup(kind, response, IntVal(items), 10, 0)
    second = _followup_request(first, phase, g1, at, True)
    _, g2, _ = _gov_step(_gov_sample(c1, at), caps, second)
    return g2


def _wit_gov_01_grant():
    s = Solver()
    initial, _ = _gov_initial()
    caps = GovCaps(*Ints("tcap scap mcap"), True, True, True)
    now, retry_until, deadline = Ints("now retry_until deadline")
    c0 = _gov_sample(initial, now)
    first = GovRequest(now, retry_until, True, deadline, 1, True)
    c1, granted, _ = _gov_step(c0, caps, first)
    s.add(
        c0.turn >= 0, c0.session >= 0, granted, c1.turn == c0.turn + 1,
        _followup_example(RETRY, THROTTLED, 10, 65),
        Not(_followup_example(RETRY, THROTTLED, 9, 65)),
        _followup_example(FALLBACK, UNSUPPORTED, 10, 16),
        Not(_followup_example(FALLBACK, UNSUPPORTED, 10, 31)),
        Not(_followup_example(FALLBACK, THROTTLED, 10, 16)),
    )
    return s


def _wit_gov_02_cache_hit():
    s = Solver()
    delivered_b, (now, created, ttl) = Bool("delivered_b"), Ints("now created ttl")
    req, ent = _make_ints(CacheKey, "req"), _make_ints(CacheKey, "ent")
    kind, debit, delivered_a = _decide((False, True, True, delivered_b), (now, created, ttl), req, ent)
    s.add(ttl > 0, Not(delivered_b), kind == SERVE_CACHE, debit == 0, delivered_a == delivered_b)
    return s


THEOREMS = {
    "THM-GOV-01a: atomic serialized two-writer debit enforces exact +1, caps, and expiry": _thm_gov_01a_debit,
    "THM-GOV-01b: exact ceiling coverage for 64/15 and totals 6 (64) / 11 (128)": _thm_gov_01b_ceiling,
    "THM-GOV-01c: exact 429 retry_until_ms maximum never shortens embargo": _thm_gov_01c_monotone_retry,
    "THM-GOV-02: decide() enforces 11-field cache equality and zero debit on skip/hit": _thm_gov_02_cache,
}

CONTROLS = {
    "NEG-GOV-01a: stale-read-then-write debit race overshoots cap": _neg_gov_01a_stale_race,
    "NEG-GOV-01b: missing 429 retry_until_ms embargo grants during backoff": _neg_gov_01b_missing_embargo,
    "NEG-GOV-01c: omitting cooldown shortens 429 embargo when cooldown dominates": _neg_gov_01c_drop_cooldown,
    "NEG-GOV-01d: omitting Retry-After shortens 429 embargo when Retry-After dominates": _neg_gov_01d_drop_retry_after,
    "NEG-GOV-02a: non-strict TTL <= accepts expired cache at exact boundary": _neg_gov_02a_non_strict_ttl,
    "NEG-GOV-02b: cache key omitting policy revision or group boundaries serves mismatch": _neg_gov_02b_omitted_key_fields,
}

WITNESSES = {
    "WIT-GOV-01: eligible prompt within cap and outside backoff grants permit": _wit_gov_01_grant,
    "WIT-GOV-02: authorized fresh matching cache hit serves with zero debit": _wit_gov_02_cache_hit,
}


def build_checks():
    entries = [(label, "unsat", fn) for label, fn in THEOREMS.items()]
    entries.extend((label, "sat", fn) for label, fn in CONTROLS.items())
    entries.extend((label, "sat", fn) for label, fn in WITNESSES.items())
    return entries
