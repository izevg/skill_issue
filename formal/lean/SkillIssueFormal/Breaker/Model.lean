/-!
Atomic-lease circuit breaker state machine model with epoch fencing and trip origin.
Matches docs/specs/core/activation-and-formal-invariants.md section 3.
-/

namespace SkillIssueFormal.Breaker

inductive Mode where
  | closed
  | openState
  | halfOpen
deriving BEq, DecidableEq, Repr

inductive TripOrigin where
  | transport
  | transientHttp
  | auth
deriving BEq, DecidableEq, Repr

inductive FailureKind where
  | transport
  | transientHttp
  | auth
  | unsupported
  | httpShape
  | parse
deriving BEq, DecidableEq, Repr

def classifyFailure (k : FailureKind) : Option TripOrigin :=
  match k with
  | FailureKind.transport => some TripOrigin.transport
  | FailureKind.transientHttp => some TripOrigin.transientHttp
  | FailureKind.auth => some TripOrigin.auth
  | FailureKind.unsupported => none
  | FailureKind.httpShape => none
  | FailureKind.parse => none

def isTripping (k : FailureKind) : Bool :=
  (classifyFailure k).isSome

inductive ClosedOutcome where
  | success
  | nonTripping
  | failure (kind : FailureKind)
deriving BEq, DecidableEq, Repr

inductive ProbeOutcome where
  | success
  | nonTrippingExhausted
  | trippingFailure (origin : TripOrigin)
  | localPolicyRejection
deriving BEq, DecidableEq, Repr

structure BreakerParams where
  failureThreshold : Nat
  cooldownMs : Nat
  probeLeaseMs : Nat
  hThreshold : failureThreshold ≥ 1
  hCooldown : cooldownMs > 0
  hLease : probeLeaseMs > 0

structure BreakerState where
  mode : Mode
  consecutiveFails : Nat
  openUntilMs : Nat
  tripOrigin : Option TripOrigin
  probeOwner : Option Nat
  probeLeaseUntilMs : Nat
  probeEpoch : Nat
deriving BEq, DecidableEq, Repr

def allowRequest (st : BreakerState) (nowMs : Nat) : Bool :=
  match st.mode with
  | Mode.closed => true
  | Mode.openState => decide (nowMs ≥ st.openUntilMs)
  | Mode.halfOpen => decide (nowMs > st.probeLeaseUntilMs)

def openWithOrigin (p : BreakerParams) (st : BreakerState)
    (origin : TripOrigin) (fails nowMs : Nat) : BreakerState :=
  { st with
      mode := Mode.openState
      consecutiveFails := fails
      openUntilMs := nowMs + p.cooldownMs
      tripOrigin := some origin
      probeOwner := none
      probeLeaseUntilMs := 0
      probeEpoch := st.probeEpoch + 1 }

/-- Admit a request while Closed, returning the fenced epoch for its completion. -/
def admitClosed (st : BreakerState) : Option Nat :=
  match st.mode with
  | Mode.closed => some st.probeEpoch
  | _ => none

/-- Complete a Closed request fenced by its admission epoch. -/
def completeClosed (p : BreakerParams) (st : BreakerState)
    (reqEpoch : Nat) (outcome : ClosedOutcome) (nowMs : Nat) : Option BreakerState :=
  match st.mode with
  | Mode.closed =>
      if reqEpoch ≠ st.probeEpoch then none
      else
        match outcome with
        | ClosedOutcome.success =>
            some { st with consecutiveFails := 0, tripOrigin := none }
        | ClosedOutcome.nonTripping => some st
        | ClosedOutcome.failure kind =>
            match classifyFailure kind with
            | none => some st
            | some origin =>
                let fails := st.consecutiveFails + 1
                if origin = TripOrigin.auth || fails ≥ p.failureThreshold then
                  some (openWithOrigin p st origin fails nowMs)
                else
                  some { st with consecutiveFails := fails }
  | _ => none

def recordClosedFailure (p : BreakerParams) (st : BreakerState)
    (kind : FailureKind) (nowMs : Nat) : BreakerState :=
  match completeClosed p st st.probeEpoch (ClosedOutcome.failure kind) nowMs with
  | some st' => st'
  | none => st

def claimProbe (p : BreakerParams) (st : BreakerState)
    (owner : Nat) (nowMs : Nat) : Option BreakerState :=
  match st.mode with
  | Mode.closed => none
  | Mode.openState =>
      if nowMs < st.openUntilMs then none
      else
        some { st with
                 mode := Mode.halfOpen
                 probeOwner := some owner
                 probeLeaseUntilMs := nowMs + p.probeLeaseMs
                 probeEpoch := st.probeEpoch + 1 }
  | Mode.halfOpen =>
      if nowMs ≤ st.probeLeaseUntilMs then none
      else
        some { st with
                 mode := Mode.halfOpen
                 probeOwner := some owner
                 probeLeaseUntilMs := nowMs + p.probeLeaseMs
                 probeEpoch := st.probeEpoch + 1 }

def completeProbe (p : BreakerParams) (st : BreakerState)
    (owner epoch : Nat) (outcome : ProbeOutcome) (nowMs : Nat) : Option BreakerState :=
  match st.mode, st.probeOwner with
  | Mode.halfOpen, some curOwner =>
      if owner ≠ curOwner || epoch ≠ st.probeEpoch || nowMs > st.probeLeaseUntilMs then
        none
      else
        match outcome with
        | ProbeOutcome.success | ProbeOutcome.nonTrippingExhausted =>
            some { st with
                     mode := Mode.closed
                     consecutiveFails := 0
                     openUntilMs := 0
                     tripOrigin := none
                     probeOwner := none
                     probeLeaseUntilMs := 0
                     probeEpoch := st.probeEpoch + 1 }
        | ProbeOutcome.trippingFailure origin =>
            some (openWithOrigin p st origin (st.consecutiveFails + 1) nowMs)
        | ProbeOutcome.localPolicyRejection =>
            some { st with
                     mode := Mode.openState
                     openUntilMs := max st.openUntilMs (nowMs + p.cooldownMs)
                     probeOwner := none
                     probeLeaseUntilMs := 0
                     probeEpoch := st.probeEpoch + 1 }
  | _, _ => none

end SkillIssueFormal.Breaker
