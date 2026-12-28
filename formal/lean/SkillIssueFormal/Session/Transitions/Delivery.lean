import SkillIssueFormal.Session.Model

/-! Canonical request, native-read, and terminal evidence checks. -/

namespace SkillIssueFormal.Session

def validTerminalEvidence (nowMs : Int) (p : PendingLoad) (rep : TerminalReport) : Bool :=
  decide (rep.tuple = p.tuple) &&
  match rep.outcome with
  | .fullSuccess receipt =>
      p.wholeFile && receipt.wholeFile && receipt.untransformed &&
      decide (receipt.tuple = p.tuple ∧
        0 ≤ receipt.receiptTsMs ∧ receipt.receiptTsMs ≤ min p.deadlineMs nowMs)
  | .partialResult reason | .failed reason => nonEmptyStr reason
  | .timedOut => decide (p.deadlineMs < nowMs)

def terminalOk (r : Registry) (s : SessionState) (b : BindingState) (rep : TerminalReport)
    (nowMs : Int) : Bool :=
  match b.pending, activeEntry r s b.key.skillId with
  | some p, some row =>
      decide ((b.state = .loadRequested ∧
          (rep.tuple.channel = .nativeRead →
            r.pendingNativeOrigins rep.tuple.nativeOriginKey = some ⟨rep.tuple, none⟩)) ∧
        rep.tuple.target = s.identity ∧
        rep.tuple.scopedKey = b.key ∧ row.activeKey = b.key ∧ b.gen = s.gen ∧
        rep.tuple.gen = s.gen ∧ rep.tuple.fp = b.fp ∧ row.fp = b.fp ∧
        rep.tuple.digest = row.digest ∧ rep.tuple.bytes = row.bytes) &&
      row.available && validTerminalEvidence nowMs p rep
  | _, _ => false

def applyTerminalOutcome (b : BindingState) (rep : TerminalReport) : BindingState :=
  match rep.outcome with
  | .fullSuccess receipt =>
      { b with
        state := .delivered
        pending := none
        evidence := some ⟨rep.tuple.channel, receipt.receiptTsMs, rep.tuple.digest, rep.tuple.bytes⟩ }
  | .partialResult _ | .failed _ | .timedOut =>
      { b with state := .unknown, pending := none, evidence := none }

def nativeReadOk (r : Registry) (s : SessionState) (b : BindingState) (rep : NativeReadReport)
    (nowMs : Int) : Bool :=
  match activeEntry r s b.key.skillId with
  | some e =>
      decide ((rep.target = s.identity ∧
          r.pendingNativeOrigins ⟨rep.target, rep.gen, rep.toolUseId⟩ = none) ∧
        rep.scopedKey = b.key ∧ e.activeKey = b.key ∧
        rep.fp = e.fp ∧ b.fp = e.fp ∧ rep.gen = s.gen ∧ b.gen = s.gen ∧
        rep.digest = e.digest ∧ rep.bytes = e.bytes ∧ 0 ≤ rep.receiptTsMs ∧ rep.receiptTsMs ≤ nowMs) &&
      b.pending.isNone && e.available && rep.wholeFile && rep.untransformed
  | none => false

def loadRequestOk (r : Registry) (s : SessionState) (b : BindingState) (p : PendingLoad)
    (nowMs : Int) : Bool :=
  let t := p.tuple
  decide (b.key = t.scopedKey ∧ b.fp = t.fp ∧ b.gen = s.gen ∧
    b.state ≠ .loadRequested ∧ b.state ≠ .delivered ∧
    t.invocation ∉ s.seenInvocations ∧ nowMs ≤ p.deadlineMs ∧
    (t.channel = .nativeRead → r.pendingNativeOrigins t.nativeOriginKey = none)) &&
  match activeEntry r s b.key.skillId with
  | some e => e.available && decide (e.activeKey = b.key ∧ e.fp = b.fp ∧
      e.digest = t.digest ∧ e.bytes = t.bytes)
  | none => false

end SkillIssueFormal.Session
