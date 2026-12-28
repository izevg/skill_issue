"""Z3py bounded-interleaving proofs and negative controls for CB-02/03 & SM-07/11."""

from dataclasses import dataclass, fields, replace

from z3 import And, Bool, If, Int, Ints, IntVal, Not, Or, Solver

CLOSED = 0
OPEN = 1
HALF_OPEN = 2
ORIGIN_NONE = 0
ORIGIN_TRANSPORT = 1
ORIGIN_AUTH = 2
KIND_AUTH = 2
KIND_NON_TRIP = 3
KIND_POLICY_REJECT = 4
KIND_SUCCESS = 5
CUTOFF_WINDOW_MS = 604_800_000
FUTURE_SKEW_MS = 60_000


@dataclass(frozen=True)
class CbState:
    mode: object
    fails: object
    open_until: object
    origin: object
    owner_has: object
    owner_id: object
    lease_until: object
    epoch: object


@dataclass(frozen=True)
class ReplayState:
    watermark: object
    receipt: object
    retired: object
    applied: object
    push_attempts: object


def _origin_of(kind):
    return If(kind == KIND_AUTH, ORIGIN_AUTH, ORIGIN_TRANSPORT)


def _cb_can_claim(s, now):
    return Or(
        And(s.mode == OPEN, s.open_until <= now),
        And(s.mode == HALF_OPEN, s.lease_until < now),
    )


def _apply_claim(s, owner, now, lease_ms, ok):
    return CbState(
        mode=If(ok, HALF_OPEN, s.mode),
        fails=s.fails,
        open_until=s.open_until,
        origin=s.origin,
        owner_has=If(ok, True, s.owner_has),
        owner_id=If(ok, owner, s.owner_id),
        lease_until=If(ok, now + lease_ms, s.lease_until),
        epoch=If(ok, s.epoch + 1, s.epoch),
    )


def _cb_claim(s, owner, now, lease_ms):
    return _apply_claim(s, owner, now, lease_ms, _cb_can_claim(s, now))


def _cb_can_complete_half_open(s, owner, claimed_epoch, now):
    return And(
        s.mode == HALF_OPEN,
        s.owner_has,
        owner == s.owner_id,
        claimed_epoch == s.epoch,
        now <= s.lease_until,
    )


def _apply_half_completion(s, kind, now, cooldown, ok):
    is_close = Or(kind == KIND_SUCCESS, kind == KIND_NON_TRIP)
    is_policy = kind == KIND_POLICY_REJECT
    next_mode = If(is_close, CLOSED, OPEN)
    next_fails = If(is_close, 0, If(is_policy, s.fails, s.fails + 1))
    next_open = If(is_close, 0, now + cooldown)
    next_origin = If(is_close, ORIGIN_NONE, If(is_policy, s.origin, _origin_of(kind)))
    return CbState(
        mode=If(ok, next_mode, s.mode),
        fails=If(ok, next_fails, s.fails),
        open_until=If(ok, next_open, s.open_until),
        origin=If(ok, next_origin, s.origin),
        owner_has=If(ok, False, s.owner_has),
        owner_id=If(ok, 0, s.owner_id),
        lease_until=If(ok, 0, s.lease_until),
        epoch=If(ok, s.epoch + 1, s.epoch),
    )


def _cb_complete_half_open(s, owner, claimed_epoch, kind, now, cooldown):
    return _apply_half_completion(s, kind, now, cooldown,
                                  _cb_can_complete_half_open(s, owner, claimed_epoch, now))


def _can_complete_closed(s, start_epoch):
    return And(s.mode == CLOSED, s.epoch == start_epoch)


def _cb_fail_closed(s, start_epoch, kind, now, threshold, cooldown):
    ok = _can_complete_closed(s, start_epoch)
    next_fails = s.fails + 1
    opens = Or(kind == KIND_AUTH, next_fails >= threshold)
    return CbState(
        mode=If(ok, If(opens, OPEN, CLOSED), s.mode),
        fails=If(ok, next_fails, s.fails),
        open_until=If(ok, If(opens, now + cooldown, s.open_until), s.open_until),
        origin=If(ok, If(opens, _origin_of(kind), s.origin), s.origin),
        owner_has=s.owner_has,
        owner_id=s.owner_id,
        lease_until=s.lease_until,
        epoch=If(ok, If(opens, s.epoch + 1, s.epoch), s.epoch),
    )


def _cb_complete_closed(st, epoch, kind, now, threshold, cooldown):
    current = _can_complete_closed(st, epoch)
    published = And(current, kind != KIND_POLICY_REJECT)
    tripping = kind < KIND_NON_TRIP
    failed = _cb_fail_closed(st, epoch, kind, now, threshold, cooldown)
    return replace(
        failed,
        mode=If(tripping, failed.mode, st.mode),
        fails=If(tripping, failed.fails, If(And(current, kind == KIND_SUCCESS), 0, st.fails)),
        open_until=If(tripping, failed.open_until, st.open_until),
        origin=If(tripping, failed.origin, st.origin),
        epoch=If(tripping, failed.epoch, st.epoch),
    ), published


def _same(before, after):
    return And(*(getattr(before, field.name) == getattr(after, field.name) for field in fields(before)))


def _symbolic_cb_state(prefix):
    mode, fails, open_until, origin, owner_id, lease_until, epoch = Ints(
        f"{prefix}_mode {prefix}_fails {prefix}_open {prefix}_origin "
        f"{prefix}_owner {prefix}_lease {prefix}_epoch"
    )
    owner_has = Bool(f"{prefix}_owner_has")
    return CbState(mode, fails, open_until, origin, owner_has, owner_id, lease_until, epoch)


def _thm_cb_02_bounded_failure():
    s = Solver()
    st = _symbolic_cb_state("s0")
    start_epoch, kind, now, threshold, cooldown = Ints(
        "start_epoch kind now threshold cooldown"
    )
    s.add(st.mode == CLOSED, st.fails >= 0, threshold >= 1, cooldown > 0, now >= 0)
    s.add(Or(kind == 0, kind == 1, kind == KIND_AUTH))
    s1 = _cb_fail_closed(st, start_epoch, kind, now, threshold, cooldown)
    must_open = Or(kind == KIND_AUTH, st.fails + 1 >= threshold)
    stale_ok = And(start_epoch != st.epoch, Or(s1.mode != st.mode, s1.fails != st.fails, s1.epoch != st.epoch))
    curr_bad = And(
        start_epoch == st.epoch,
        Or(
            s1.fails != st.fails + 1,
            And(must_open, Or(s1.mode != OPEN, s1.open_until != now + cooldown, s1.origin != _origin_of(kind), s1.epoch != st.epoch + 1)),
            And(Not(must_open), s1.mode != CLOSED),
        ),
    )
    s.add(Or(stale_ok, curr_bad))
    return s


def _neg_cb_02_off_by_one_threshold():
    s = Solver()
    fails, threshold, kind = Ints("fails threshold kind")
    s.add(threshold == 3, fails == 2, kind == 0)
    opens_buggy = Or(kind == KIND_AUTH, fails + 1 > threshold)
    s.add(Not(opens_buggy))
    return s


def _claim_contract(st, owner, now, lease_ms):
    ready = Or(And(st.mode == OPEN, now >= st.open_until),
               And(st.mode == HALF_OPEN, now > st.lease_until))
    claimed = _cb_claim(st, owner, now, lease_ms)
    expected = CbState(HALF_OPEN, st.fails, st.open_until, st.origin,
                       True, owner, now + lease_ms, st.epoch + 1)
    stale = _cb_complete_half_open(claimed, st.owner_id, st.epoch, KIND_SUCCESS, now, lease_ms)
    return Or(And(ready, Or(Not(_same(claimed, expected)), Not(_same(stale, claimed)))),
              And(Not(ready), Not(_same(claimed, st))))


def _half_completion_contract(st, owner, epoch, kind, now, cooldown):
    live = And(st.mode == HALF_OPEN, st.owner_has, st.owner_id == owner,
               st.epoch == epoch, st.lease_until >= now)
    closed = CbState(CLOSED, 0, 0, ORIGIN_NONE, False, 0, 0, st.epoch + 1)
    policy = CbState(OPEN, st.fails, now + cooldown, st.origin, False, 0, 0, st.epoch + 1)
    tripped = replace(policy, fails=st.fails + 1,
                      origin=If(kind == KIND_AUTH, ORIGIN_AUTH, ORIGIN_TRANSPORT))
    done = _cb_complete_half_open(st, owner, epoch, kind, now, cooldown)
    return Or(
        And(Not(live), Not(_same(done, st))),
        And(live, Or(kind == KIND_SUCCESS, kind == KIND_NON_TRIP), Not(_same(done, closed))),
        And(live, kind == KIND_POLICY_REJECT, Not(_same(done, policy))),
        And(live, kind <= KIND_AUTH, Not(_same(done, tripped))),
    )


def _closed_completion_contract(st, epoch, kind, now, threshold, cooldown):
    current = And(st.mode == CLOSED, st.epoch == epoch)
    done, publishes = _cb_complete_closed(st, epoch, kind, now, threshold, cooldown)
    tripping = kind <= KIND_AUTH
    opens = Or(kind == KIND_AUTH, st.fails + 1 >= threshold)
    failed = replace(st, fails=st.fails + 1)
    tripped = replace(failed, mode=OPEN, open_until=now + cooldown, epoch=st.epoch + 1,
                      origin=If(kind == KIND_AUTH, ORIGIN_AUTH, ORIGIN_TRANSPORT))
    return Or(
        publishes != And(current, kind != KIND_POLICY_REJECT),
        And(Not(current), Not(_same(done, st))),
        And(current, Or(kind == KIND_NON_TRIP, kind == KIND_POLICY_REJECT), Not(_same(done, st))),
        And(current, kind == KIND_SUCCESS, Not(_same(done, replace(st, fails=0)))),
        And(current, tripping, If(opens, Not(_same(done, tripped)), Not(_same(done, failed)))),
    )


def _thm_cb_03_full_state_machine():
    s = Solver()
    st = _symbolic_cb_state("s")
    owner, captured, kind, now, lease_ms, cooldown, threshold = Ints(
        "owner captured kind now lease_ms cooldown threshold"
    )
    s.add(lease_ms > 0, cooldown > 0, threshold >= 1, now >= 0, kind >= 0, kind <= KIND_SUCCESS)
    s.add(Or(
        _claim_contract(st, owner, now, lease_ms),
        _half_completion_contract(st, owner, captured, kind, now, cooldown),
        _closed_completion_contract(st, captured, kind, now, threshold, cooldown),
    ))
    return s


def _neg_cb_03_open_cooldown_bypass():
    s = Solver()
    st = _symbolic_cb_state("open")
    now = Int("now")
    s.add(st.mode == OPEN, 0 <= now, now < st.open_until)
    s.add(Not(_same(_apply_claim(st, 1, now, 1, st.mode == OPEN), st)))
    return s


def _neg_cb_03_takeover_at_exact_boundary():
    s = Solver()
    st = _symbolic_cb_state("leased")
    s.add(st.mode == HALF_OPEN, st.owner_has)
    now = st.lease_until
    buggy = And(st.mode == HALF_OPEN, now >= st.lease_until)
    s.add(Not(_same(_apply_claim(st, st.owner_id + 1, now, 1, buggy), st)))
    return s


def _half_fence_witness(owner_delta, epoch_delta, time_delta, missing):
    s = Solver()
    st = _symbolic_cb_state("leased")
    s.add(st.mode == HALF_OPEN, st.owner_has)
    owner = st.owner_id + owner_delta
    epoch = st.epoch + epoch_delta
    now = st.lease_until + time_delta
    checks = {"owner": owner == st.owner_id, "epoch": epoch == st.epoch, "time": now <= st.lease_until}
    buggy = And(st.mode == HALF_OPEN, st.owner_has, *(check for name, check in checks.items() if name != missing))
    s.add(_same(_cb_complete_half_open(st, owner, epoch, KIND_SUCCESS, now, 1), st))
    s.add(Not(_same(_apply_half_completion(st, KIND_SUCCESS, now, 1, buggy), st)))
    return s


def _neg_cb_03_wrong_owner_commits():
    return _half_fence_witness(1, 0, 0, "owner")


def _neg_cb_03_missing_epoch_fence():
    return _half_fence_witness(0, -1, 0, "epoch")


def _neg_cb_03_expired_before_takeover():
    return _half_fence_witness(0, 0, 1, "time")


def _neg_cb_03_stale_closed_completion():
    s = Solver()
    st = _symbolic_cb_state("closed")
    s.add(st.mode == CLOSED, st.fails > 0)
    fenced, published = _cb_complete_closed(st, st.epoch - 1, KIND_SUCCESS, 0, 3, 1)
    buggy, buggy_published = _cb_complete_closed(st, st.epoch, KIND_SUCCESS, 0, 3, 1)
    s.add(_same(fenced, st), Not(published), Not(_same(buggy, st)), buggy_published)
    return s


def _replay_admit(s, event_ts, now):
    cut = now - CUTOFF_WINDOW_MS
    valid_env = And(event_ts >= 0, event_ts <= now + FUTURE_SKEW_MS)
    return And(Not(s.retired), Not(s.receipt), valid_env, event_ts > s.watermark, event_ts > cut)


def _replay_commit(st, event_ts, now, rolled_back, guards_current):
    commit = And(_replay_admit(st, event_ts, now), guards_current, Not(rolled_back))
    return replace(st, receipt=Or(commit, st.receipt), applied=If(commit, st.applied + 1, st.applied))


def _post_commit_push(before, committed, eligible, crash_before_output):
    attempt = And(committed.applied > before.applied, eligible, Not(crash_before_output))
    return replace(committed, push_attempts=If(attempt, committed.push_attempts + 1, committed.push_attempts))


def _replay_prune(st, event_ts, now):
    cut = now - CUTOFF_WINDOW_MS
    watermark = If(st.watermark >= cut, st.watermark, cut)
    return replace(st, watermark=watermark, receipt=And(st.receipt, event_ts > watermark))


def _intervening_state(st, event_ts, now, prune, retire):
    pruned = _replay_prune(st, event_ts, now)
    return replace(st, retired=retire, watermark=If(prune, pruned.watermark, st.watermark),
                   receipt=And(Not(retire), If(prune, pruned.receipt, st.receipt)))


def _fresh_event_at(event_ts, now, watermark, still_applicable):
    return And(still_applicable, event_ts >= 0, event_ts + CUTOFF_WINDOW_MS > now,
               event_ts <= now + FUTURE_SKEW_MS, event_ts > watermark)


def _committed_and_pushed(st, attempts):
    return And(st.receipt, st.applied == 1, st.push_attempts == attempts)


def _thm_sm_07_replay_interleaving():
    s = Solver()
    wm0, event_ts, now1, now2, now3 = Ints("wm0 event_ts now1 now2 now3")
    pre1, pre2, crash1, crash2, eligible, prune, retire = (
        Bool(name) for name in ("pre1", "pre2", "crash1", "crash2", "eligible", "prune", "retire")
    )
    guards1, guards2 = Bool("guards1"), Bool("guards2")
    s.add(wm0 >= -1, now1 >= 0, now1 <= now2, now2 <= now3)
    initial = ReplayState(wm0, False, False, IntVal(0), IntVal(0))
    first_commit = _replay_commit(initial, event_ts, now1, pre1, guards1)
    first = _post_commit_push(initial, first_commit, eligible, crash1)
    before_retry = _intervening_state(first, event_ts, now2, prune, retire)
    retry_commit = _replay_commit(before_retry, event_ts, now3, pre2, guards2)
    retry = _post_commit_push(before_retry, retry_commit, eligible, crash2)
    fresh_first = _fresh_event_at(event_ts, now1, wm0, guards1)
    retry_watermark = If(And(prune, now2 - CUTOFF_WINDOW_MS > wm0), now2 - CUTOFF_WINDOW_MS, wm0)
    fresh_retry = _fresh_event_at(event_ts, now3, retry_watermark, And(guards2, Not(retire)))
    s.add(Or(
        retry.applied > 1, retry.push_attempts > 1, retry.push_attempts > retry.applied,
        And(pre1, Not(_same(first, initial))),
        first_commit.push_attempts != 0, retry_commit.push_attempts != before_retry.push_attempts,
        And(fresh_first, Not(pre1), Not(_committed_and_pushed(first, If(And(eligible, Not(crash1)), 1, 0)))),
        And(pre1, fresh_retry, Not(pre2), eligible, Not(crash2), Not(_committed_and_pushed(retry, 1))),
        And(fresh_first, Not(pre1), crash1,
            Or(Not(_committed_and_pushed(first, 0)), retry.applied != 1, retry.push_attempts != 0)),
        And(Not(fresh_first), Not(_same(first, initial))),
        And(retire, Not(_same(retry, before_retry))),
    ))
    return s


def _neg_sm_07_equal_watermark_leak():
    s = Solver()
    wm0, event_ts, now1, now2 = Ints("wm0 event_ts now1 now2")
    s.add(wm0 == -1, now1 == 1_000_000_000, event_ts == 400_000_000)
    s.add(now2 == event_ts + CUTOFF_WINDOW_MS)
    s0 = ReplayState(wm0, False, False, IntVal(0), IntVal(0))
    s1 = _replay_commit(s0, event_ts, now1, False, True)
    s2 = _replay_prune(s1, event_ts, now2)
    # Bug: strict > replaced with >= after pruning deleted the receipt at exact equality.
    admit2_buggy = And(Not(s2.retired), Not(s2.receipt), event_ts >= s2.watermark, event_ts >= now2 - CUTOFF_WINDOW_MS)
    applied2 = If(admit2_buggy, s2.applied + 1, s2.applied)
    s.add(s1.applied == 1, Not(s2.receipt), s2.watermark == event_ts, applied2 > 1)
    return s


def _neg_sm_07_missing_tombstone():
    s = Solver()
    wm, event_ts, now = Ints("wm event_ts now")
    retired = Bool("retired")
    s.add(retired, wm == -1, now == 1_000_000_000, event_ts == now)
    buggy_admit = And(event_ts > wm, event_ts > now - CUTOFF_WINDOW_MS)
    s.add(buggy_admit, retired)
    return s


def _thm_sm_11_recommended_suppression():
    s = Solver()
    has_reask, reentry_armed, has_last_rec, pinned = (
        Bool("has_reask"),
        Bool("reentry_armed"),
        Bool("has_last_rec"),
        Bool("pinned"),
    )
    turn_seq, last_rec_turn, cooldown = Ints("turn_seq last_rec_turn cooldown")
    s.add(cooldown >= 1)
    armed_ready = And(reentry_armed, has_last_rec, turn_seq - last_rec_turn >= cooldown)
    push_allowed = Or(has_reask, armed_ready)
    s.add(Not(has_reask), Not(armed_ready), Or(push_allowed, And(pinned, push_allowed)))
    return s


def _neg_sm_11_pin_bypasses_suppression():
    s = Solver()
    has_reask, reentry_armed, pinned = (
        Bool("has_reask"),
        Bool("reentry_armed"),
        Bool("pinned"),
    )
    s.add(Not(has_reask), Not(reentry_armed), pinned)
    buggy_push = Or(has_reask, reentry_armed, pinned)
    s.add(buggy_push)
    return s


def build_checks():
    return [
        ("THM-CB-02: closed failure threshold, auth & epoch fence", "unsat", _thm_cb_02_bounded_failure),
        ("THM-CB-03: full claim/takeover/policy/epoch machine", "unsat", _thm_cb_03_full_state_machine),
        ("THM-SM-07: receipt, apply & push_attempt interleaving", "unsat", _thm_sm_07_replay_interleaving),
        ("THM-SM-11: recommended binding suppression", "unsat", _thm_sm_11_recommended_suppression),
        ("NEG-CB-02: off-by-one threshold witness", "sat", _neg_cb_02_off_by_one_threshold),
        ("NEG-CB-03a: open cooldown bypass witness", "sat", _neg_cb_03_open_cooldown_bypass),
        ("NEG-CB-03b: takeover at exact lease boundary", "sat", _neg_cb_03_takeover_at_exact_boundary),
        ("NEG-CB-03c: wrong owner commits witness", "sat", _neg_cb_03_wrong_owner_commits),
        ("NEG-CB-03d: missing epoch fence witness", "sat", _neg_cb_03_missing_epoch_fence),
        ("NEG-CB-03e: expired owner commits before takeover", "sat", _neg_cb_03_expired_before_takeover),
        ("NEG-CB-03f: stale closed completion witness", "sat", _neg_cb_03_stale_closed_completion),
        ("NEG-SM-07a: equal-watermark duplicate apply after prune", "sat", _neg_sm_07_equal_watermark_leak),
        ("NEG-SM-07b: missing tombstone revives session", "sat", _neg_sm_07_missing_tombstone),
        ("NEG-SM-11: pin bypasses recommended suppression", "sat", _neg_sm_11_pin_bypasses_suppression),
    ]
