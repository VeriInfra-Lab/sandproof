import Qedup
import Proofs.Units.GuestService.BranchdAuth.Proof.BranchdAuth
import Proofs.Units.GuestRuntime.BranchPath.Proof.BranchPath

/-!
# Mode 2 `sandproof-branchd` Multi-Branch Isolation Composition (`BranchdIsolationSafety`)

Composes the 15 `L3:KernelProved` theorems extracted directly from the Mode 2 zero-kernel-patch
Btrfs + `sandproof-branchd` guest daemon (`crates/guest/service/src/branchd/{registry,http_plane}.rs`)
and guest namespace path containment engine (`crates/guest/runtime/src/branch_ns.rs`):

1. **Released-branch 401 & cross-branch token rejection (`BranchdAuth`, 10 theorems)**:
   - Once a branch is unregistered (`branch_active = false`), every HTTP route (`/health`, `/init`,
     and protected endpoints) unconditionally returns `401 Unauthorized` with `close = true`.
   - Protected routes and `/init` require both an active branch and a valid, constant-time matched
     token; missing/duplicate/invalid headers or out-of-range bytes/lengths are rejected.
   - Branch registration rejects invalid `branch_id` metadata (empty, `> 256` bytes, `/` or `\0`)
     and `keeper_pid = Some(0)`.
   - Process signaling (`kill`) is allowed iff the branch is active AND the target PID belongs to
     that branch's own command table.

2. **Cross-branch path, symlink, and `/proc/<pid>/root` containment (`BranchPath`, 5 theorems)**:
   - Stepping `..` at containment depth `0` is unconditionally rejected (`RejectTraversal`), and
     `.`, `..`, and normal segments maintain exact non-overflowing depth bounds.
   - Symlink resolution rejects loops at `≥ 40` hops and empty/NUL targets, and re-anchors absolute
     symlink targets to depth `0` inside the branch's `root_fd` rather than host `/`.
   - Guest paths reject empty, NUL-containing, or `> 4096`-byte inputs; `/proc/<pid>/root` mount
     paths require exact 3-segment literal `/proc/<nonzero-u32>/root` structure.

Together with Mode 1's crash-resilient pause/restore safety (`SystemCompositionV9`), this closes
both halves of the SOSP paper's verification story: Mode 1 proves pause/unload/restore never loses
user data, and Mode 2 proves multi-branch token/path/process isolation inside `sandproof-branchd`.
-/

namespace Proofs.Properties.Mode2BranchdIsolationSafety

open Proofs.Units.GuestService.BranchdAuth
open Proofs.Units.GuestRuntime.BranchPath

@[qedup.property id := "mode2_branchd_isolation_safety",
  uses := [
    "unit:guest_service::branchd_auth#decide_http_auth_inactive_always_401",
    "unit:guest_service::branchd_auth#decide_http_auth_health_iff",
    "unit:guest_service::branchd_auth#decide_http_auth_protected_iff",
    "unit:guest_service::branchd_auth#decide_http_auth_init_iff",
    "unit:guest_service::branchd_auth#permits_header_auth_iff",
    "unit:guest_service::branchd_auth#valid_token_syntax_bounds",
    "unit:guest_service::branchd_auth#valid_token_byte_bounds",
    "unit:guest_service::branchd_auth#valid_branch_id_meta_iff",
    "unit:guest_service::branchd_auth#valid_keeper_pid_rejects_zero",
    "unit:guest_service::branchd_auth#permits_branch_signal_iff",
    "unit:guest_runtime::branch_path#step_containment_depth_rejects_root_escape",
    "unit:guest_runtime::branch_path#step_containment_depth_transitions",
    "unit:guest_runtime::branch_path#step_symlink_redirect_guards",
    "unit:guest_runtime::branch_path#accepts_guest_path_meta_bounds",
    "unit:guest_runtime::branch_path#accepts_proc_pid_root_meta_iff"
  ],
  stack := "pure_lean"]
def Mode2BranchdIsolationSafety : Prop :=
  -- Token auth, released-branch 401 gate, registration & process signal isolation
  (DecideHttpAuthInactiveAlways401 ∧
   DecideHttpAuthHealthIff ∧
   DecideHttpAuthProtectedIff ∧
   DecideHttpAuthInitIff ∧
   PermitsHeaderAuthIff ∧
   ValidTokenLenBounds ∧
   ValidTokenByteBounds ∧
   ValidBranchIdMetaIff ∧
   ValidKeeperPidRejectsZero ∧
   PermitsBranchSignalIff) ∧
  -- Branch root_fd path traversal, symlink re-anchoring, and /proc/<pid>/root isolation
  (StepContainmentDepthRejectsRootEscape ∧
   StepContainmentDepthTransitions ∧
   StepSymlinkRedirectGuards ∧
   AcceptsGuestPathMetaBounds ∧
   AcceptsProcPidRootMetaIff)

@[qedup.proof of := Mode2BranchdIsolationSafety]
theorem mode2_branchd_isolation_safety_ok : Mode2BranchdIsolationSafety :=
  ⟨⟨decide_http_auth_inactive_always_401_ok,
    decide_http_auth_health_iff_ok,
    decide_http_auth_protected_iff_ok,
    decide_http_auth_init_iff_ok,
    permits_header_auth_iff_ok,
    valid_token_len_bounds_ok,
    valid_token_byte_bounds_ok,
    valid_branch_id_meta_iff_ok,
    valid_keeper_pid_rejects_zero_ok,
    permits_branch_signal_iff_ok⟩,
   ⟨step_containment_depth_rejects_root_escape_ok,
    step_containment_depth_transitions_ok,
    step_symlink_redirect_guards_ok,
    accepts_guest_path_meta_bounds_ok,
    accepts_proc_pid_root_meta_iff_ok⟩⟩

end Proofs.Properties.Mode2BranchdIsolationSafety
