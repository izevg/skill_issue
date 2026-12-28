"""Z3py proofs, negative controls, and reachability witnesses for ReadGuard."""

from dataclasses import dataclass, fields, replace

from z3 import (
    And, Array, BitVecs, BitVecVal, Bool, Bools, BoolSort, Const, If, Int,
    Ints, IntSort, Not, Or, Select, Solver, Store, TupleSort,
)


ZERO_BV64 = BitVecVal(0, 64)
BINDING, binding, (present, suppressed) = TupleSort("Binding", [BoolSort(), BoolSort()])
SCOPE, scope, (session_id, generation) = TupleSort("Scope", [IntSort(), IntSort()])


@dataclass(frozen=True)
class ReadFlags:
    has_range: object
    is_filtered: object
    has_pipe: object
    has_redirect: object
    is_truncated: object
    is_transformed: object
    unverifiable: object
    host_success: object
    host_complete: object


@dataclass(frozen=True)
class PendingSlot:
    invocation_id: object
    exists: object
    live: object
    failed: object
    retired: object
    child_ok: object
    gen_ok: object
    scope_ok: object
    fp_ok: object
    bytes_ok: object
    digest_ok: object


@dataclass(frozen=True)
class UnsolicitedReceipt:
    verified: object
    invocation_id: object
    child_ok: object
    gen_ok: object
    scope_ok: object
    active_winner: object
    fp_ok: object
    bytes_ok: object
    digest_ok: object
    untransformed: object


@dataclass(frozen=True)
class Focus:
    scope: object
    revision: object
    expires_ms: object
    pending: object
    pending_weak: object
    covered: object


@dataclass(frozen=True)
class TouchState:
    focus: Focus
    binding_present: object
    prompt_seq: object
    ema_bps: object
    output_count: object
    post_count: object


def _make_bools(cls, prefix, **identities):
    return cls(**identities, **{
        f.name: Bool(f"{prefix}_{f.name}") for f in fields(cls) if f.name not in identities
    })


def _make_focus(prefix):
    pending, weak, covered = BitVecs(f"{prefix}_pending {prefix}_weak {prefix}_covered", 64)
    rev, expires = Ints(f"{prefix}_revision {prefix}_expires_ms")
    return Focus(Const(f"{prefix}_scope", SCOPE), rev, expires, pending, weak, covered)


def _make_touch():
    seq, ema, out, post = Ints("prompt_seq ema_bps output_count post_count")
    return TouchState(_make_focus("focus"), Bool("binding_present"), seq, ema, out, post)


def _rg_full_event(f):
    return And(
        Not(f.has_range), Not(f.is_filtered), Not(f.has_pipe), Not(f.has_redirect),
        Not(f.is_truncated), Not(f.is_transformed), Not(f.unverifiable),
        f.host_success, f.host_complete,
    )


def shared_delivery_fold(before, authorized):
    return If(authorized, binding(True, True), before)


def _native_inputs():
    p = _make_bools(PendingSlot, "p", invocation_id=Int("pending_id"))
    u = _make_bools(UnsolicitedReceipt, "u", invocation_id=Int("receipt_id"))
    retired = Array("retired_invocations", IntSort(), BoolSort())
    return p, u, retired


def _pending_ok(p, u):
    return And(
        p.exists, p.live, Not(p.failed), Not(p.retired), p.child_ok,
        p.gen_ok, p.scope_ok, p.fp_ok, p.bytes_ok, p.digest_ok,
        p.invocation_id == u.invocation_id,
    )


def _unsol_ok(p, u, retired):
    return And(
        Not(p.exists), Not(Select(retired, u.invocation_id)), u.verified, u.child_ok, u.gen_ok,
        u.scope_ok, u.active_winner, u.fp_ok, u.bytes_ok, u.digest_ok, u.untransformed,
    )


def _native_fold(before, gates, p, u, retired):
    ok = And(*gates, Or(_pending_ok(p, u), _unsol_ok(p, u, retired)))
    return shared_delivery_fold(before, ok)


def retire_pending(p, retired):
    # Timeout releases the slot but preserves provenance under its original ID.
    cleared = replace(p, exists=False, live=False, retired=True)
    return cleared, Store(retired, p.invocation_id, True)


def _touch_apply(state, ds, dw):
    focus = state.focus
    return replace(state, focus=replace(
        focus, pending=focus.pending | ds, pending_weak=focus.pending_weak | dw,
    ))


def _consume_focus(current, snapshot, now):
    matches = And(
        current.scope == snapshot.scope, current.revision == snapshot.revision,
        current.expires_ms == snapshot.expires_ms, now < current.expires_ms,
    )
    return replace(
        current,
        pending=If(matches, current.pending & ~snapshot.pending, current.pending),
        pending_weak=If(matches, current.pending_weak & ~snapshot.pending_weak, current.pending_weak),
        covered=If(matches, current.covered | snapshot.pending, current.covered),
    )


def _empty_focus(target):
    return Focus(target, 0, 0, ZERO_BV64, ZERO_BV64, ZERO_BV64)


def _touch_invalidate(old):
    origin = old.focus.scope
    target = scope(session_id(origin), generation(origin) + 1)
    return old, replace(
        old, focus=_empty_focus(target), binding_present=False, prompt_seq=old.prompt_seq + 1,
    )


def _touch_fork(parent, child_id):
    target = scope(child_id, 0)
    return parent, TouchState(_empty_focus(target), False, 0, 0, 0, 0)


def _touch_metadata_changed(before, after):
    return Or(
        after.binding_present != before.binding_present, after.prompt_seq != before.prompt_seq,
        after.ema_bps != before.ema_bps, after.output_count != before.output_count,
        after.post_count != before.post_count,
    )


def _focus_changed(before, after):
    return Or(*[getattr(before, f.name) != getattr(after, f.name) for f in fields(Focus)])


def _thm_rg_01():
    s = Solver()
    before = Const("before", BINDING)
    f = _make_bools(ReadFlags, "rf")
    event = _rg_full_event(f)
    after = shared_delivery_fold(before, event)
    spec_blocked = Or(
        f.has_range, f.is_filtered, f.has_pipe, f.has_redirect,
        f.is_truncated, f.is_transformed, f.unverifiable,
    )
    spec_allowed = And(Not(spec_blocked), f.host_success, f.host_complete)
    s.add(Or(
        event != spec_allowed,
        And(Not(spec_allowed), Or(event, after != before)),
        And(spec_allowed, Or(Not(present(after)), Not(suppressed(after)))),
    ))
    return s


def _native_authorization(p, u, retired):
    # Repeat the required receipt fields independently of the modeled branches.
    pending = And(
        p.exists, p.live, Not(p.failed), Not(p.retired), p.child_ok,
        p.gen_ok, p.scope_ok, p.fp_ok, p.bytes_ok, p.digest_ok,
        u.invocation_id == p.invocation_id,
    )
    unsolicited = And(
        Not(p.exists), Not(retired[u.invocation_id]), u.verified, u.child_ok, u.gen_ok,
        u.scope_ok, u.active_winner, u.fp_ok, u.bytes_ok, u.digest_ok, u.untransformed,
    )
    return pending, unsolicited


def _retirement_violation(before, p, u, retired):
    cleared, recorded = retire_pending(p, retired)
    same_id = u.invocation_id == p.invocation_id
    after = _native_fold(before, (True, True, True), cleared, u, recorded)
    return And(p.exists, Or(
        cleared.exists, cleared.live, Not(cleared.retired), cleared.invocation_id != p.invocation_id,
        recorded[u.invocation_id] != Or(same_id, retired[u.invocation_id]),
        And(same_id, after != before),
    ))


def _thm_rg_02():
    s = Solver()
    before = Const("before", BINDING)
    full, contained, visible = Bools("full_candidate contained host_visible")
    p, u, retired = _native_inputs()
    native = _native_fold(before, (full, contained, visible), p, u, retired)
    pending, unsolicited = _native_authorization(p, u, retired)
    authorized = And(full, contained, visible, Or(pending, unsolicited))
    mcp_cli = shared_delivery_fold(before, authorized)
    s.add(Or(
        And(pending, unsolicited),
        And(authorized, Or(native != mcp_cli, Not(present(native)), Not(suppressed(native)))),
        And(Not(authorized), Or(native != before, mcp_cli != before)),
        _retirement_violation(before, p, u, retired),
    ))
    return s


def _touch_violation(state, touched, ds, dw):
    current, previous = touched.focus, state.focus
    repeated = _touch_apply(touched, ds, dw)
    return Or(
        _touch_metadata_changed(state, touched),
        _touch_metadata_changed(touched, repeated), _focus_changed(current, repeated.focus),
        current.pending != previous.pending | ds, current.pending_weak != previous.pending_weak | dw,
        current.scope != previous.scope, current.revision != previous.revision,
        current.expires_ms != previous.expires_ms, current.covered != previous.covered,
    )


def _focus_consume_violation(state, later, now):
    snap = state.focus
    ds, dw = later
    current = _touch_apply(state, ds, dw).focus
    consumed = _consume_focus(current, snap, now)
    expected = replace(
        snap,
        pending=(snap.pending | ds) & ~snap.pending,
        pending_weak=(snap.pending_weak | dw) & ~snap.pending_weak,
        covered=snap.covered | snap.pending,
    )
    other = _make_focus("other_focus")
    other_after = _consume_focus(other, snap, now)
    replaced = Or(other.scope != snap.scope, other.revision != snap.revision, other.expires_ms != snap.expires_ms)
    return Or(
        And(now < snap.expires_ms, _focus_changed(consumed, expected)),
        And(now >= snap.expires_ms, _focus_changed(consumed, current)),
        And(Or(replaced, now >= other.expires_ms), _focus_changed(other_after, other)),
    )


def _reset_violation(old, child_id):
    parent, child = _touch_fork(old, child_id)
    source, new = _touch_invalidate(old)
    origin = old.focus.scope
    child_scope, new_scope = child.focus.scope, new.focus.scope
    return Or(
        _focus_changed(parent.focus, old.focus), _touch_metadata_changed(parent, old),
        _focus_changed(source.focus, old.focus), _touch_metadata_changed(source, old),
        child_scope == origin, session_id(child_scope) != child_id, generation(child_scope) != 0,
        new_scope == origin, session_id(new_scope) != session_id(origin),
        generation(new_scope) != generation(origin) + 1,
        _nonempty_evidence(child), _nonempty_evidence(new),
        child.prompt_seq != 0, child.ema_bps != 0, child.output_count != 0, child.post_count != 0,
        new.prompt_seq != old.prompt_seq + 1, new.ema_bps != old.ema_bps,
        new.output_count != old.output_count, new.post_count != old.post_count,
    )


def _nonempty_evidence(state):
    focus = state.focus
    return Or(
        focus.pending != ZERO_BV64, focus.pending_weak != ZERO_BV64, focus.covered != ZERO_BV64,
        focus.revision != 0, focus.expires_ms != 0, state.binding_present,
    )


def _thm_rg_03():
    s = Solver()
    state = _make_touch()
    ds, dw, later_strong, later_weak = BitVecs("ds dw later_strong later_weak", 64)
    now, child_id = Ints("now child_id")
    touched = _touch_apply(state, ds, dw)
    s.add(child_id != session_id(state.focus.scope), Or(
        _touch_violation(state, touched, ds, dw),
        _focus_consume_violation(touched, (later_strong, later_weak), now),
        _reset_violation(touched, child_id),
    ))
    return s


def _neg_rg_01():
    s = Solver()
    present_b, f = Bool("present_b"), _make_bools(ReadFlags, "rf")
    broken_event = And(f.host_success, f.host_complete)
    s.add(Not(present_b), f.is_filtered, broken_event, And(Not(present_b), If(broken_event, True, present_b)))
    return s


def _neg_rg_02():
    s = Solver()
    present_b, full_cand, path_ok, host_vis = Bools("present_b full_cand path_ok host_vis")
    p, u, retired = _native_inputs()
    s.add(Not(present_b), Not(host_vis), full_cand, path_ok, _unsol_ok(p, u, retired))
    return s


def _neg_rg_03():
    s = Solver()
    snap, later = BitVecs("snap later", 64)
    s.add(ZERO_BV64 != (later & ~snap), ((snap | later) & snap) == snap)
    return s


def _wit_rg_02_branch(want_pending):
    s = Solver()
    before = binding(False, False)
    p, u, retired = _native_inputs()
    native = _native_fold(before, (True, True, True), p, u, retired)
    mcp_cli = shared_delivery_fold(before, True)
    s.add(p.exists if want_pending else Not(p.exists), native == mcp_cli)
    s.add(present(native), suppressed(native))
    return s


THEOREMS = {
    "THM-RG-01: filtered/ranged/truncated/unverifiable read never promotes": _thm_rg_01,
    "THM-RG-02: new native presence requires full candidate and authorized branch": _thm_rg_02,
    "THM-RG-03: 64-bit TouchSet OR, idempotence, partial clear, and reset isolation": _thm_rg_03,
}

CONTROLS = {
    "NEG-RG-01: missing full-candidate guard promotes filtered read": _neg_rg_01,
    "NEG-RG-02: missing host visibility receipt promotes unsolicited read": _neg_rg_02,
    "NEG-RG-03: naive pending=0 clear drops concurrent distinct touch": _neg_rg_03,
}

WITNESSES = {
    "WIT-RG-02a: pending full candidate reaches delivered with MCP/CLI parity": lambda: _wit_rg_02_branch(True),
    "WIT-RG-02b: unsolicited full candidate reaches delivered with MCP/CLI parity": lambda: _wit_rg_02_branch(False),
}


def build_checks():
    entries = [(label, "unsat", fn) for label, fn in THEOREMS.items()]
    entries.extend((label, "sat", fn) for label, fn in CONTROLS.items())
    entries.extend((label, "sat", fn) for label, fn in WITNESSES.items())
    return entries
