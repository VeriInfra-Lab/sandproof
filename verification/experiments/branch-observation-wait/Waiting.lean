import SandboxModel.Boundaries.Revocation.Model

namespace BranchObservationWaiting

inductive Phase where
  | waiting
  | eligible
  | cancelled
  | sent
  deriving DecidableEq

/-- Call-site transition contract. The original Rust control flow provides
    the observation, deadline and sole forwarding site as separate premises. -/
inductive Step : Phase → Phase → Nat → Prop where
  | poll : Step .waiting .waiting 0
  | grant {same timely observed : Bool}
      (h : same = true ∧ timely = true ∧ observed = true) :
      Step .waiting .eligible 0
  | cancelWait : Step .waiting .cancelled 0
  | cancelPermit : Step .eligible .cancelled 0
  | forward : Step .eligible .sent 1

inductive Run : Phase → Phase → Nat → Prop where
  | nil : Run p p 0
  | next : Step p q n → Run q r m → Run p r (n + m)

theorem waiting_step_does_not_dispatch (h : Step .waiting q n) : n = 0 := by
  cases h <;> rfl

theorem cancelled_has_no_late_dispatch (h : Run .cancelled q n) :
    q = .cancelled ∧ n = 0 := by
  cases h with
  | nil => exact ⟨rfl, rfl⟩
  | next h _ => cases h

theorem sent_has_no_second_dispatch (h : Run .sent q n) :
    q = .sent ∧ n = 0 := by
  cases h with
  | nil => exact ⟨rfl, rfl⟩
  | next h _ => cases h

theorem at_most_one_forward (h : Run p q n) : n ≤ 1 := by
  induction h with
  | nil => decide
  | next step tail ih =>
    cases step with
    | poll => simpa using ih
    | grant => simpa using ih
    | cancelWait => simpa using ih
    | cancelPermit => simpa using ih
    | forward =>
      have finished := sent_has_no_second_dispatch tail
      simp [finished.2]

end BranchObservationWaiting
