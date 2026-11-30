namespace SandboxModel.BranchCheckpoint.MaterialAdoption

structure Binding where
  operation : Nat
  incarnation : Nat
  manifest : Nat
  deriving DecidableEq

inductive Phase where
  | reserved
  | sealed
  | published
  | adopted
  deriving DecidableEq

/-- Storage steps ordered across the two durable boundaries. An uncertain
commit can stutter in its old state or land in its ordinary successor. -/
inductive Step : Phase → Phase → Prop where
  | seal : Step .reserved .sealed
  | publish : Step .sealed .published
  | commit : Step .published .adopted
  | observe (phase : Phase) : Step phase phase

def receipt (phase : Phase) (saved requested : Binding) : Option Binding :=
  if phase = .adopted ∧ saved = requested then some saved else none

theorem receipt_requires_commit_and_exact_binding {phase : Phase} {saved requested : Binding}
    (h : receipt phase saved requested = some saved) :
    phase = .adopted ∧ saved = requested := by
  by_cases accepted : phase = .adopted ∧ saved = requested
  · exact accepted
  · simp [receipt, accepted] at h

theorem first_adopting_step_requires_published {phase : Phase}
    (h : Step phase .adopted) (fresh : phase ≠ .adopted) :
    phase = .published := by
  cases h with
  | commit => rfl
  | observe => exact False.elim (fresh rfl)

theorem published_before_commit_has_no_receipt (saved : Binding) :
    receipt .published saved saved = none := by
  simp [receipt]

def file_exists_receipt (phase : Phase) (saved : Binding) : Option Binding :=
  if phase = .published ∨ phase = .adopted then some saved else none

def unbound_receipt (phase : Phase) (saved : Binding) : Option Binding :=
  if phase = .adopted then some saved else none

private def original : Binding := ⟨1, 1, 2⟩
private def nextIncarnation : Binding := ⟨1, 2, 2⟩

theorem file_existence_rule_has_counterexample :
    file_exists_receipt .published original ≠ receipt .published original original := by
  decide

theorem unbound_replay_has_counterexample :
    unbound_receipt .adopted original ≠ receipt .adopted original nextIncarnation := by
  decide

end SandboxModel.BranchCheckpoint.MaterialAdoption
