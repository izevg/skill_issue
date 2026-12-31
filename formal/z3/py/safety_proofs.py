"""Z3py models for pinned walks, lexical preflight, and parsed configuration patches."""

from dataclasses import dataclass, replace

from z3 import (
    And, Array, ArraySort, Bool, Concat, Empty, If, Ints, IntVal, IntSort, K, Not, Or,
    PrefixOf, Select, SeqSort, Solver, Store, StringVal, Unit,
)

DISCOVERY, RESOURCE = range(2)
REGISTERED_ROOT, VERIFIED_SKILL_DIR, DIRECTORY, REGULAR_FILE, SYMLINK = range(5)
TOK_NORMAL, TOK_DOT, TOK_DOTDOT, TOK_ABS, TOK_NUL, TOK_DRIVE, TOK_UNC, TOK_STREAM, TOK_DEVICE = range(9)
NO_HANDLE = -1
STEP_LIMIT = 256
OK, ESCAPE_DENIED, DEPTH_EXCEEDED = range(3)


@dataclass(frozen=True)
class FileView:
    entries: object
    live_parent: object
    opened_id: object
    live_id: object
    kind: object
    mount: object


@dataclass(frozen=True)
class Pinned:
    registered_root: object
    skill_directory: object


@dataclass(frozen=True)
class Walk:
    handle: object
    depth: object
    opens: object
    outcome: object

    @property
    def verified(self):
        return self.outcome == OK


@dataclass(frozen=True)
class Prefix:
    depth: object
    valid: object


def _select_anchor(fs, pins, operation):
    discovery = operation == DISCOVERY
    handle = If(discovery, pins.registered_root, pins.skill_directory)
    kind = If(discovery, REGISTERED_ROOT, VERIFIED_SKILL_DIR)
    verified = And(handle >= 0, Select(fs.kind, handle) == kind,
                   Select(fs.opened_id, handle) == Select(fs.live_id, handle))
    return Walk(If(verified, handle, NO_HANDLE), 0, 0, If(verified, OK, ESCAPE_DENIED))


def _open_component(fs, parent, component, kind):
    child = Select(Select(fs.entries, parent.handle), component)
    issued = And(parent.verified, parent.opens < STEP_LIMIT)
    # All live relationships are examined in the same protected view at acceptance.
    verified = And(
        issued, child >= 0, Select(fs.kind, child) == kind,
        Select(fs.live_parent, child) == parent.handle,
        Select(fs.mount, child) == Select(fs.mount, parent.handle),
        Select(fs.opened_id, child) == Select(fs.live_id, child),
    )
    outcome = If(Not(parent.verified), parent.outcome,
                 If(Not(issued), DEPTH_EXCEEDED, If(verified, OK, ESCAPE_DENIED)))
    return Walk(If(verified, child, NO_HANDLE), parent.depth + If(verified, 1, 0),
                parent.opens + If(issued, 1, 0), outcome)


def _resolve(fs, pins, operation, components):
    walk = _select_anchor(fs, pins, operation)
    for name in components[:-1]:
        walk = _open_component(fs, walk, name, DIRECTORY)
    leaf_type = If(operation == DISCOVERY, VERIFIED_SKILL_DIR, REGULAR_FILE)
    return _open_component(fs, walk, components[-1], leaf_type)


def _read_handle(result, requested):
    permitted = And(result.verified, requested == result.handle)
    return If(permitted, requested, NO_HANDLE)


def _symbolic_fs():
    return FileView(Array("entries", IntSort(), ArraySort(IntSort(), IntSort())),
                    *(Array(name, IntSort(), IntSort())
                      for name in ("live_parent", "opened_id", "live_id", "kind", "mount")))


def _expected_chain(fs, root, root_type, components, leaf_type):
    first = Select(Select(fs.entries, root), components[0])
    leaf = Select(Select(fs.entries, first), components[1])
    bound = And(
        root >= 0, first >= 0, leaf >= 0,
        Select(fs.kind, root) == root_type, Select(fs.kind, first) == DIRECTORY,
        Select(fs.kind, leaf) == leaf_type,
        Select(fs.live_parent, first) == root, Select(fs.live_parent, leaf) == first,
        Select(fs.mount, root) == Select(fs.mount, first), Select(fs.mount, root) == Select(fs.mount, leaf),
        *(Select(fs.opened_id, handle) == Select(fs.live_id, handle) for handle in (root, first, leaf)),
    )
    return leaf, bound


def _read_contract(fs, pins, operation, components, requested):
    discovery = operation == DISCOVERY
    root = pins.registered_root if discovery else pins.skill_directory
    root_type = REGISTERED_ROOT if discovery else VERIFIED_SKILL_DIR
    leaf_type = VERIFIED_SKILL_DIR if discovery else REGULAR_FILE
    leaf, rooted = _expected_chain(fs, root, root_type, components, leaf_type)
    result = _resolve(fs, pins, operation, components)
    return And(
        result.verified == rooted,
        result.handle == If(rooted, leaf, NO_HANDLE),
        Or(Not(rooted), And(result.opens == 2, result.depth == 2)),
        _read_handle(result, requested) == If(And(rooted, requested == leaf), leaf, NO_HANDLE),
    )


def _example_fs():
    unknown = K(IntSort(), IntVal(NO_HANDLE))
    entries = K(IntSort(), K(IntSort(), IntVal(NO_HANDLE)))
    for parent, name, child in ((0, 10, 1), (1, 20, 2), (2, 10, 3), (3, 20, 4), (1, 30, 5)):
        entries = Store(entries, parent, Store(Select(entries, parent), name, child))
    parents, kinds, identity = unknown, unknown, unknown
    for handle, parent, kind in ((0, -1, REGISTERED_ROOT), (1, 0, DIRECTORY),
                                 (2, 1, VERIFIED_SKILL_DIR), (3, 2, DIRECTORY),
                                 (4, 3, REGULAR_FILE), (5, 1, SYMLINK)):
        parents = Store(parents, handle, parent)
        kinds = Store(kinds, handle, kind)
        identity = Store(identity, handle, 100 + handle)
    return FileView(entries, parents, identity, identity, kinds, K(IntSort(), IntVal(0)))


def _thm_path_01_rooted_walk():
    s = Solver()
    root, skill, a, b, requested = Ints("root skill a b requested")
    fs, pins = _symbolic_fs(), Pinned(root, skill)
    example, example_pins = _example_fs(), Pinned(0, 2)
    discovered = _resolve(example, example_pins, DISCOVERY, (10, 20))
    resource = _resolve(example, Pinned(0, discovered.handle), RESOURCE, (10, 20))
    s.add(Or(
        Not(_read_contract(fs, pins, DISCOVERY, (a, b), requested)),
        Not(_read_contract(fs, pins, RESOURCE, (a, b), requested)),
        _read_handle(discovered, 2) != 2, _read_handle(resource, 4) != 4,
        _read_handle(resource, 3) != NO_HANDLE,
    ))
    return s


def _is_bad_tok(token):
    return Or(token == TOK_ABS, token == TOK_NUL, token == TOK_DRIVE, token == TOK_UNC,
              token == TOK_STREAM, token == TOK_DEVICE)


def _scan_component(prefix, token):
    depth = If(token == TOK_NORMAL, prefix.depth + 1,
               If(token == TOK_DOTDOT, prefix.depth - 1, prefix.depth))
    return Prefix(depth, And(prefix.valid, Not(_is_bad_tok(token)), depth >= 0))


def _scan_tokens(start_depth, tokens):
    prefix = Prefix(start_depth, start_depth >= 0)
    for token in tokens:
        prefix = _scan_component(prefix, token)
    return prefix


def _expected_prefix(previous, token):
    depth = previous.depth + If(token == TOK_NORMAL, 1, 0) - If(token == TOK_DOTDOT, 1, 0)
    relative = Or(token == TOK_NORMAL, token == TOK_DOT, token == TOK_DOTDOT)
    return Prefix(depth, And(previous.valid, relative,
                             Or(token != TOK_DOTDOT, previous.depth > 0)))


def _valid_token(token):
    return And(token >= TOK_NORMAL, token <= TOK_DEVICE)


def _open_after_scan(fs, start, scan, next_name, kind):
    outcome = If(scan.valid, start.outcome, ESCAPE_DENIED)
    return _open_component(fs, replace(start, outcome=outcome), next_name, kind)


def _scan_before_open(fs, start, tokens, next_name, kind):
    scan = _scan_tokens(start.depth, tokens)
    return _open_after_scan(fs, start, scan, next_name, kind)


def _resume_link(parent, link):
    # Target resolution starts at the verified link's parent and inherits the open trace.
    return replace(parent, opens=link.opens, outcome=link.outcome)


def _expanded_target(fs, parent, link, tokens):
    start = _resume_link(parent, link)
    return _scan_before_open(fs, start, tokens, 20, VERIFIED_SKILL_DIR)


def _prefix_induction(token, depth, valid):
    base = _scan_tokens(depth, ())
    next_prefix = _scan_component(Prefix(depth, valid), token)
    expected = _expected_prefix(Prefix(depth, valid), token)
    return And(base.depth == depth, base.valid == (depth >= 0),
               next_prefix.depth == expected.depth, next_prefix.valid == expected.valid,
               Or(Not(next_prefix.valid), next_prefix.depth >= 0))


def _thm_path_04_pre_io_rejection():
    s = Solver()
    a, b, depth = Ints("a b depth")
    valid = Bool("valid_prefix")
    s.add(_valid_token(a), _valid_token(b), Or(Not(valid), depth >= 0))
    fs = _example_fs()
    anchor = _select_anchor(fs, Pinned(0, 2), DISCOVERY)
    parent = _open_component(fs, anchor, 10, DIRECTORY)
    link = _open_component(fs, parent, 30, SYMLINK)
    ext = _scan_before_open(fs, anchor, (a, b), 10, DIRECTORY)
    sym = _expanded_target(fs, parent, link, (a, b))
    ext_valid = _expected_prefix(_expected_prefix(Prefix(0, True), a), b).valid
    sym_valid = _expected_prefix(_expected_prefix(Prefix(parent.depth, True), a), b).valid
    arbitrary = _open_after_scan(fs, parent, Prefix(depth, valid), 20, VERIFIED_SKILL_DIR)
    s.add(Or(
        Not(_prefix_induction(a, depth, valid)),
        anchor.depth != 0, anchor.opens != 0,
        Not(link.verified), link.opens != parent.opens + 1, parent.depth != 1,
        ext.opens != If(ext_valid, 1, 0), ext.outcome != If(ext_valid, OK, ESCAPE_DENIED),
        sym.opens != link.opens + If(sym_valid, 1, 0), sym.outcome != If(sym_valid, OK, ESCAPE_DENIED),
        And(Not(valid), Or(arbitrary.opens != parent.opens, arbitrary.outcome != ESCAPE_DENIED)),
    ))
    return s


def _neg_path_01_prefix_bug():
    s = Solver()
    root_seg, candidate_seg = StringVal("b"), StringVal("bc")
    root = Concat(StringVal("/a/"), root_seg)
    candidate = Concat(StringVal("/a/"), candidate_seg, StringVal("/x"))
    s.add(PrefixOf(root, candidate), root_seg != candidate_seg)
    return s


def _neg_path_04_missing_prefix_underflow():
    s = Solver()
    fs = _example_fs()
    anchor = _select_anchor(fs, Pinned(0, 2), DISCOVERY)
    scan = _scan_tokens(anchor.depth, (TOK_DOTDOT, TOK_NORMAL))
    correct = _open_after_scan(fs, anchor, scan, 10, DIRECTORY)
    buggy = _open_after_scan(fs, anchor, replace(scan, valid=scan.depth >= 0), 10, DIRECTORY)
    s.add(correct.opens == 0, buggy.opens > correct.opens)
    return s


def _neg_path_04_unscanned_symlink_target():
    s = Solver()
    fs = _example_fs()
    parent = _open_component(fs, _select_anchor(fs, Pinned(0, 2), DISCOVERY), 10, DIRECTORY)
    link = _open_component(fs, parent, 30, SYMLINK)
    correct = _expanded_target(fs, parent, link, (TOK_ABS, TOK_NORMAL))
    start = _resume_link(parent, link)
    buggy = _open_after_scan(fs, start, Prefix(start.depth, True), 20, VERIFIED_SKILL_DIR)
    s.add(link.verified, correct.opens == link.opens, buggy.opens > correct.opens)
    return s


@dataclass(frozen=True)
class OwnedEntry:
    container: object
    owner: object
    key: object
    payload: object

    def address(self):
        return self.container, self.owner, self.key


PAYLOADS = SeqSort(IntSort())


def _apply_patch_doc(doc, entry, blind_append=False):
    previous = Select(doc, *entry.address())
    payload = Unit(entry.payload)
    appended = Store(doc, *entry.address(), Concat(previous, payload))
    if blind_append:
        return appended
    return If(previous == Empty(PAYLOADS), appended, Store(doc, *entry.address(), payload))


def _patch_inputs():
    doc = Array("parsed_containers", IntSort(), IntSort(), IntSort(), PAYLOADS)
    return doc, OwnedEntry(*Ints("target_container target_owner target_key new_payload"))


def _thm_patch_01_idempotent():
    s = Solver()
    doc, entry = _patch_inputs()
    other = Ints("other_container other_owner other_key")
    once = _apply_patch_doc(doc, entry)
    twice = _apply_patch_doc(once, entry)
    before = Select(doc, *entry.address())
    after = Select(once, *entry.address())
    changed_neighbor = And(Or(*(a != b for a, b in zip(other, entry.address()))),
                           Select(once, *other) != Select(doc, *other))
    s.add(Or(
        twice != once, changed_neighbor,
        And(before == Empty(PAYLOADS), after != Unit(entry.payload)),
        And(before != Empty(PAYLOADS), after != Unit(entry.payload)),
    ))
    return s


def _neg_patch_01_blind_append():
    s = Solver()
    doc, entry = _patch_inputs()
    s.add(Select(doc, *entry.address()) == Empty(PAYLOADS))
    once = _apply_patch_doc(doc, entry, blind_append=True)
    twice = _apply_patch_doc(once, entry, blind_append=True)
    s.add(Select(once, *entry.address()) == Unit(entry.payload))
    s.add(Select(twice, *entry.address()) != Select(once, *entry.address()))
    return s


def build_checks():
    return [
        ("THM-PATH-01: rooted walk & separate read handle", "unsat", _thm_path_01_rooted_walk),
        ("THM-PATH-04: pre-I/O & symlink target lexical rejection", "unsat", _thm_path_04_pre_io_rejection),
        ("THM-PATCH-01: ownership-keyed doc patch idempotence", "unsat", _thm_patch_01_idempotent),
        ("NEG-PATH-01: string prefix accepts /a/bc/x", "sat", _neg_path_01_prefix_bug),
        ("NEG-PATH-04a: missing '..' underflow opens path", "sat", _neg_path_04_missing_prefix_underflow),
        ("NEG-PATH-04b: unscanned symlink target opens path", "sat", _neg_path_04_unscanned_symlink_target),
        ("NEG-PATCH-01: blind append breaks doc idempotence", "sat", _neg_patch_01_blind_append),
    ]
