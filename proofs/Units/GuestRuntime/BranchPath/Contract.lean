import Qedup
import Aeneas
import Extracted.SandproofGuestRuntime.Types
import Extracted.SandproofGuestRuntime.Funs

namespace Proofs.Units.GuestRuntime.BranchPath

open Aeneas Aeneas.Std Result
open Extracted.SandproofGuestRuntime
open Extracted.SandproofGuestRuntime.branch_ns

/-- **Branch root traversal barrier**: stepping `..` at containment depth `0` is strictly
rejected (`RejectTraversal`), so no path can escape the branch's `root_fd`. -/
@[qedup.spec id := "step_containment_depth_rejects_root_escape", root := "sandproof_guest_runtime::branch_ns::step_containment_depth"]
def StepContainmentDepthRejectsRootEscape : Prop :=
  step_containment_depth 0#usize SegmentKind.ParentDotDot =
    ok PathStepOutcome.RejectTraversal

/-- Exact depth transitions across all 3 `SegmentKind` arms, including underflow (`d = 0` on
`ParentDotDot` → `RejectTraversal`) and `usize` overflow (`d + 1 > Usize.max` on `Normal` →
`RejectResourceExhausted`). -/
@[qedup.spec id := "step_containment_depth_transitions", root := "sandproof_guest_runtime::branch_ns::step_containment_depth"]
def StepContainmentDepthTransitions : Prop :=
  ∀ (d : Std.Usize),
    (step_containment_depth d SegmentKind.EmptyOrDot = ok (PathStepOutcome.Continue d)) ∧
    (step_containment_depth d SegmentKind.ParentDotDot = ok PathStepOutcome.RejectTraversal ↔
      d.val = 0) ∧
    (∀ d', step_containment_depth d SegmentKind.ParentDotDot = ok (PathStepOutcome.Continue d') ↔
      (0 < d.val ∧ d'.val + 1 = d.val)) ∧
    (∀ d', step_containment_depth d SegmentKind.Normal = ok (PathStepOutcome.Continue d') ↔
      (d.val + 1 ≤ Usize.max ∧ d'.val = d.val + 1)) ∧
    (step_containment_depth d SegmentKind.Normal = ok PathStepOutcome.RejectResourceExhausted ↔
      Usize.max < d.val + 1)

/-- **Symlink containment & loop bound**: following `≥ 40` symlinks rejects with
`RejectSymlinkLoop`, empty/NUL target rejects with `RejectInvalidPath`, and any accepted
absolute symlink target resets `next_depth = 0` (re-anchored inside the branch root,
never escaping to host `/`). -/
@[qedup.spec id := "step_symlink_redirect_guards", root := "sandproof_guest_runtime::branch_ns::step_symlink_redirect"]
def StepSymlinkRedirectGuards : Prop :=
  ∀ (depth followed : Std.Usize) (bad_target abs_target : Bool),
    (40 ≤ followed.val →
      step_symlink_redirect depth followed bad_target abs_target =
        ok PathStepOutcome.RejectSymlinkLoop) ∧
    (followed.val < 40 → bad_target = true →
      step_symlink_redirect depth followed true abs_target =
        ok PathStepOutcome.RejectInvalidPath) ∧
    (followed.val < 40 →
      step_symlink_redirect depth followed false true =
        ok (PathStepOutcome.Continue 0#usize)) ∧
    (followed.val < 40 →
      step_symlink_redirect depth followed false false =
        ok (PathStepOutcome.Continue depth))

/-- Guest path metadata check rejects empty paths, NUL bytes, and paths exceeding `4096` bytes. -/
@[qedup.spec id := "accepts_guest_path_meta_bounds", root := "sandproof_guest_runtime::branch_ns::accepts_guest_path_meta"]
def AcceptsGuestPathMetaBounds : Prop :=
  ∀ (len : Std.Usize) (has_nul : Bool),
    (accepts_guest_path_meta len has_nul = ok (PathStepOutcome.Continue 0#usize) ↔
      (1 ≤ len.val ∧ len.val ≤ 4096 ∧ has_nul = false)) ∧
    (len.val = 0 ∨ has_nul = true →
      accepts_guest_path_meta len has_nul = ok PathStepOutcome.RejectInvalidPath) ∧
    (len.val > 4096 → has_nul = false →
      accepts_guest_path_meta len false = ok PathStepOutcome.RejectResourceExhausted)

/-- Namespace `/proc/<pid>/root` validation requires exact 3 segments, literal `proc`/`root`,
ASCII digits, and a valid Linux `i32` PID (`1..=2147483647`). -/
@[qedup.spec id := "accepts_proc_pid_root_meta_iff", root := "sandproof_guest_runtime::branch_ns::accepts_proc_pid_root_meta"]
def AcceptsProcPidRootMetaIff : Prop :=
  ∀ (three_segs proc_root digits_ok : Bool) (pid : Std.U32),
    accepts_proc_pid_root_meta three_segs proc_root digits_ok pid = ok true ↔
      (three_segs = true ∧ proc_root = true ∧ digits_ok = true ∧
        1 ≤ pid.val ∧ pid.val ≤ 2147483647)

end Proofs.Units.GuestRuntime.BranchPath
