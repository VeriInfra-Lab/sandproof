import SandboxModel.BranchCheckpoint.CenterPublication
import SandboxModel.ProofAuditCommand

namespace SandboxModel.BranchCheckpoint.RetirementLifetime

structure References where
  reader : Bool
  child : Bool
  writer : Bool
  deriving DecidableEq

/-- A reserved writer to a dependent child already has its physical parent edge.
The host SQL does not distinguish it from an adopted child with the same edge. -/
def References.held (refs : References) : Bool :=
  refs.reader || (refs.child || refs.writer)

structure Host where
  cutoff : Bool
  refs : References
  removed : Bool
  deriving DecidableEq

inductive Step : Host → Host → Prop where
  | acquire (s : Host) (refs : References) (openCutoff : s.cutoff = false) :
      Step s { s with refs := refs }
  | drain (s : Host) (refs : References)
      (reader : refs.reader = true → s.refs.reader = true)
      (child : refs.child = true → s.refs.child = true)
      (writer : refs.writer = true → s.refs.writer = true) :
      Step s { s with refs := refs }
  | publishChild (s : Host) (reserved : s.refs.writer = true) :
      Step s { s with refs := { s.refs with child := true, writer := false } }
  | close (s : Host) : Step s { s with cutoff := true }
  | remove (s : Host) (closed : s.cutoff = true) (clear : s.refs.held = false) :
      Step s { s with removed := true }

/-- Cutoff and reference absence remain required even after removal. -/
def Host.safe (s : Host) : Prop :=
  s.removed = true → s.cutoff = true ∧ s.refs.held = false

private theorem held_iff (refs : References) :
    refs.held = false ↔ refs.reader = false ∧ refs.child = false ∧ refs.writer = false := by
  cases refs with
  | mk reader child writer =>
    cases reader <;> cases child <;> cases writer <;> decide

theorem step_preserves_safety {before after : Host}
    (safe : before.safe) (step : Step before after) : after.safe := by
  cases step with
  | acquire s refs openCutoff =>
    intro removed
    have impossible := (safe removed).1
    simp [openCutoff] at impossible
  | drain s refs reader child writer =>
    intro removed
    obtain ⟨closed, clear⟩ := safe removed
    obtain ⟨noReader, noChild, noWriter⟩ := (held_iff s.refs).mp clear
    refine ⟨closed, (held_iff refs).mpr ⟨?_, ?_, ?_⟩⟩
    · cases h : refs.reader with
      | false => rfl
      | true => simp [h, noReader] at reader
    · cases h : refs.child with
      | false => rfl
      | true => simp [h, noChild] at child
    · cases h : refs.writer with
      | false => rfl
      | true => simp [h, noWriter] at writer
  | publishChild s reserved =>
    intro removed
    have noWriter := ((held_iff s.refs).mp (safe removed).2).2.2
    simp [noWriter] at reserved
  | close s =>
    intro removed
    exact ⟨rfl, (safe removed).2⟩
  | remove s closed clear =>
    intro _
    exact ⟨closed, clear⟩

inductive Trace : Host → Host → Prop where
  | refl (s : Host) : Trace s s
  | next {start before after : Host} : Trace start before → Step before after → Trace start after

theorem no_removal_with_any_reference {start endState : Host}
    (initial : start.removed = false) (run : Trace start endState)
    (removed : endState.removed = true) :
    endState.refs.reader = false ∧ endState.refs.child = false ∧ endState.refs.writer = false := by
  have safe : endState.safe := by
    induction run with
    | refl s => intro contradiction; simp [initial] at contradiction
    | next _ step ih => exact step_preserves_safety ih step
  exact (held_iff endState.refs).mp (safe removed).2

/-- The receipt is checked against the original authenticated host, full permit,
adopted byte count, and the digest already installed by an earlier replay. -/
structure ReceiptChecks where
  host : Bool
  permit : Bool
  bytes : Bool
  replayDigest : Bool

def ReceiptChecks.exact (checks : ReceiptChecks) : Bool :=
  checks.host && checks.permit && checks.bytes && checks.replayDigest

inductive CommitResult where
  | confirmed
  | rejected
  | unknown (candidateLanded : Bool)

def CommitResult.confirmedView : CommitResult → Bool
  | .confirmed => true
  | .rejected | .unknown _ => false

/-- The output is a promise of released quota, not a claim about whether the
Redis write had already landed before a lost response. -/
def promisesRelease (outstanding : Bool) (receipt : Option ReceiptChecks)
    (result : CommitResult) : Bool :=
  CenterPublication.storageReleased outstanding
    (receipt.isSomeAnd ReceiptChecks.exact) result.confirmedView

theorem release_requires_matching_receipt {outstanding : Bool} {receipt : Option ReceiptChecks}
    {result : CommitResult} (released : promisesRelease outstanding receipt result = true) :
    ∃ checks, receipt = some checks ∧ checks.host = true ∧ checks.permit = true ∧
      checks.bytes = true ∧ checks.replayDigest = true := by
  have exactReceipt := (CenterPublication.retirement_release_requires_exact_confirmed_receipt
    released).2.1
  cases receipt with
  | none => simp [Option.isSomeAnd] at exactReceipt
  | some checks =>
    exact ⟨checks, rfl, by simpa [Option.isSomeAnd, ReceiptChecks.exact, Bool.and_eq_true, and_assoc] using exactReceipt⟩

theorem unknown_does_not_promise (outstanding : Bool) (receipt : Option ReceiptChecks)
    (landed : Bool) : promisesRelease outstanding receipt (.unknown landed) = false := by
  simp [promisesRelease, CenterPublication.storageReleased, CommitResult.confirmedView]

private def clear : References := ⟨false, false, false⟩
private def retained : References := ⟨true, true, true⟩
private def live : Host := ⟨false, retained, false⟩
private def wronglyRemoved : Host := ⟨true, retained, true⟩

/-- Immediate public-delete-and-remove bypasses the durable reference scan. -/
theorem delete_and_remove_is_a_counterexample : ¬ Trace live wronglyRemoved := by
  intro run
  have denied := no_removal_with_any_reference rfl run rfl
  simp [wronglyRemoved, retained] at denied

/-- A proper cutoff allows existing work to drain and still reaches settlement. -/
theorem drain_remove_confirm_is_reachable :
    (∃ finished : Host, Trace live finished ∧ finished.removed = true) ∧
      promisesRelease true (some ⟨true, true, true, true⟩) .confirmed = true := by
  refine ⟨⟨⟨true, clear, true⟩, ?_, rfl⟩, rfl⟩
  have closed : Step live ⟨true, retained, false⟩ := Step.close live
  have drained : Step ⟨true, retained, false⟩ ⟨true, clear, false⟩ :=
    Step.drain ⟨true, retained, false⟩ clear (fun _ => rfl) (fun _ => rfl) (fun _ => rfl)
  have removed : Step ⟨true, clear, false⟩ ⟨true, clear, true⟩ :=
    Step.remove ⟨true, clear, false⟩ rfl rfl
  exact Trace.next (Trace.next (Trace.next (Trace.refl live) closed) drained) removed

#audit_controller_proof no_removal_with_any_reference
#audit_controller_proof release_requires_matching_receipt
#audit_controller_proof unknown_does_not_promise
#audit_controller_proof delete_and_remove_is_a_counterexample
#audit_controller_proof drain_remove_confirm_is_reachable

end SandboxModel.BranchCheckpoint.RetirementLifetime
