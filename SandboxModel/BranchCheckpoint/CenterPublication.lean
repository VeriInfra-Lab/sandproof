namespace SandboxModel.BranchCheckpoint.CenterPublication

/-- Distinguish a selected candidate from a published, activated execution. -/
inductive Phase where
  | queued | claimed | cleaning | saved | selected | activated | failed
  deriving DecidableEq

inductive Evidence where
  | adoption | preparation | activation | cleaning | cleaned
  deriving DecidableEq

/-- A projection of the center transaction. Exactness represents comparing the
complete original plan and the authenticated host identity. The caller supplies
the evidence actually confirmed by that host's journal. -/
def observe (phase : Phase) (evidence : Evidence) (exact : Bool) : Phase :=
  if exact then
    match phase, evidence with
    | .claimed, .adoption => .saved
    | .claimed, .preparation => .selected
    | .claimed, .cleaning => .cleaning
    | .claimed, .cleaned | .cleaning, .cleaned => .failed
    | .selected, .activation => .activated
    | _, _ => phase
  else
    phase

/-- A leader observing bytes after an uncertain write has no confirmed view. -/
def publicReady (phase : Phase) (confirmed : Bool) : Bool :=
  confirmed && (decide (phase = .saved) || decide (phase = .activated))

def charged (phase : Phase) : Bool :=
  decide (phase ≠ .failed)

theorem stale_does_not_change_state (phase : Phase) (receipt : Evidence) :
    observe phase receipt false = phase := by
  rfl

theorem preparation_selects_without_publication :
    publicReady (observe .claimed .preparation true) true = false := by
  decide

theorem activation_requires_prior_selection {phase : Phase}
    (fresh : phase ≠ .activated) (h : observe phase .activation true = .activated) :
    phase = .selected := by
  cases phase <;> simp_all [observe]

theorem duplicate_does_not_replace_adoption (receipt : Evidence) :
    observe .saved receipt true = .saved := by
  cases receipt <;> rfl

theorem selected_never_reverts_to_source_cleanup (receipt : Evidence) :
    observe .selected receipt true ≠ .cleaning := by
  cases receipt <;> decide

theorem unknown_does_not_advertise_ready (phase : Phase) :
    publicReady phase false = false := by
  rfl

theorem release_requires_cleanup {phase : Phase} {receipt : Evidence}
    (held : charged phase = true) (released : charged (observe phase receipt true) = false) :
    receipt = .cleaned := by
  cases phase <;> cases receipt <;> simp_all [observe, charged]

#print axioms stale_does_not_change_state
#print axioms activation_requires_prior_selection
#print axioms release_requires_cleanup

end SandboxModel.BranchCheckpoint.CenterPublication

namespace SandboxModel.BranchCheckpoint.CenterPublication

/-- Retirement uses the original material reservation. The Boolean guards
stand for the authenticated cutoff and absence of durable references. -/
def retirementAllowed (cutoff reader child : Bool) : Bool :=
  cutoff && !reader && !child

/-- A previously issued permit still needs exact host evidence and a confirmed
center commit. Observing a candidate Redis value supplies no such evidence. -/
def storageReleased (permit exact committed : Bool) : Bool :=
  permit && exact && committed

theorem retirement_blocks_existing_reader (cutoff child : Bool) :
    retirementAllowed cutoff true child = false := by
  cases cutoff <;> rfl

theorem retirement_blocks_physical_child (cutoff reader : Bool) :
    retirementAllowed cutoff reader true = false := by
  cases cutoff <;> cases reader <;> rfl

theorem retirement_release_requires_exact_confirmed_receipt
    {permit exact committed : Bool} (released : storageReleased permit exact committed = true) :
    permit = true ∧ exact = true ∧ committed = true := by
  cases permit <;> cases exact <;> cases committed <;> simp_all [storageReleased]

#print axioms retirement_release_requires_exact_confirmed_receipt

end SandboxModel.BranchCheckpoint.CenterPublication
