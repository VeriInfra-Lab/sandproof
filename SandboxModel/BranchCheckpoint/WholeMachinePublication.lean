namespace SandboxModel.BranchCheckpoint.WholeMachinePublication

inductive MemberPhase where
  | active | revoking | released
  deriving DecidableEq

inductive MemberDecision where
  | retain | discard
  deriving DecidableEq

/-- The order and identities of these slots come from the same confirmed
  frozen list. This model abstracts the exact identity comparison and receipt
  validation performed by the center and the authenticated host. -/
def select (unexpired : Bool) (members : List MemberPhase) : List MemberDecision :=
  members.map (fun phase =>
    if unexpired then
      if phase = .active then .retain else .discard
    else .discard)

def publish (unexpired authenticated : Bool) (current : List MemberPhase)
    (receipt : List MemberDecision) : Option (List MemberDecision) :=
  if unexpired && authenticated then
    if receipt = select unexpired current then some receipt else none
  else none

theorem refuses_obsolete_selection (current : List MemberPhase)
    (receipt : List MemberDecision) (changed : receipt ≠ select true current) :
    publish true true current receipt = none := by
  simp [publish, changed]

theorem revocation_selects_discard (before after : List MemberPhase) :
    select true (before ++ .revoking :: after) =
      select true before ++ .discard :: select true after := by
  simp [select]

theorem release_selects_discard (before after : List MemberPhase) :
    select true (before ++ .released :: after) =
      select true before ++ .discard :: select true after := by
  simp [select]

theorem expiry_discards_every_slot (members : List MemberPhase) :
    select false members = members.map (fun _ => .discard) := by
  simp [select]

theorem expiry_cannot_publish (authenticated : Bool)
    (current : List MemberPhase) (receipt : List MemberDecision) :
    publish false authenticated current receipt = none := by
  simp [publish]

theorem unauthenticated_receipt_cannot_publish (unexpired : Bool)
    (current : List MemberPhase) (receipt : List MemberDecision) :
    publish unexpired false current receipt = none := by
  simp [publish]

theorem exact_current_receipt_publishes (current : List MemberPhase) :
    publish true true current (select true current) = some (select true current) := by
  simp [publish]

/-- Once a close is appended, the old installation remains an observation;
  the member never receives a route. Its charge waits for exact cleanup. -/
def appendedClose (exactCleanup : Bool) : Bool × Bool :=
  (false, !exactCleanup)

theorem appended_close_keeps_charge_after_install :
    appendedClose false = (false, true) := by rfl

theorem exact_appended_cleanup_releases_only_charge :
    appendedClose true = (false, false) := by rfl

end SandboxModel.BranchCheckpoint.WholeMachinePublication
