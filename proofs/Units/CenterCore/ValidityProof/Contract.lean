import Qedup
import Aeneas
import Extracted.SandproofCenterCore.Types
import Extracted.SandproofCenterCore.Funs

namespace Proofs.Units.CenterCore.ValidityProof

open Aeneas Aeneas.Std Result
open Extracted.SandproofCenterCore
open Extracted.SandproofCenterCore.model
open Extracted.SandproofCenterCore.validation
open Extracted.SandproofCenterCore.decision

/-- Soundness of `check_center_bounds`: returning `true` guarantees all core capacity bounds,
positive platform resources, non-empty node/tenant tables, and overflow-free destroy highwater. -/
@[qedup.spec id := "check_center_bounds_sound", root := "sandproof_center_core::validation::check_center_bounds"]
def CheckCenterBoundsSound : Prop :=
  ∀ (b : Bounds) (platform_positive : Bool)
    (nodes_len tenants_len sandboxes_len required_bytes : Std.Usize)
    (operation_highwater future_live : Std.U64),
    check_center_bounds b platform_positive nodes_len tenants_len sandboxes_len
      required_bytes operation_highwater future_live = ok true →
      1 ≤ b.max_nodes.val ∧ b.max_nodes.val ≤ 256 ∧
      1 ≤ b.max_sandboxes.val ∧ b.max_sandboxes.val ≤ 4096 ∧
      3 ≤ b.operations_per_sandbox.val ∧ b.operations_per_sandbox.val ≤ 128 ∧
      b.result_retention_ms.val > 0 ∧
      platform_positive = true ∧
      0 < nodes_len.val ∧ nodes_len.val ≤ b.max_nodes.val ∧
      0 < tenants_len.val ∧ tenants_len.val ≤ b.max_sandboxes.val ∧
      sandboxes_len.val ≤ b.max_sandboxes.val ∧
      operation_highwater.val + future_live.val ≤ Std.U64.max

/-- Highwater overflow is always rejected by `check_center_bounds`. -/
@[qedup.spec id := "check_center_bounds_rejects_highwater_overflow", root := "sandproof_center_core::validation::check_center_bounds"]
def CheckCenterBoundsRejectsHighwaterOverflow : Prop :=
  ∀ (b : Bounds) (platform_positive : Bool)
    (nodes_len tenants_len sandboxes_len required_bytes : Std.Usize)
    (operation_highwater future_live : Std.U64),
    operation_highwater.val + future_live.val > Std.U64.max →
    check_center_bounds b platform_positive nodes_len tenants_len sandboxes_len
      required_bytes operation_highwater future_live = ok false

/-- Allocation input validation rejects invalid state/create/deadline with `Invalid` and full
sandbox tables with `Capacity`. -/
@[qedup.spec id := "check_allocation_input_guards", root := "sandproof_center_core::decision::check_allocation_input"]
def CheckAllocationInputGuards : Prop :=
  ∀ (state_valid create_valid : Bool) (options_len : Std.Usize) (max_options_bytes : Std.U32)
    (startup_deadline_ms now_ms : Std.U64) (sandboxes_len : Std.Usize) (max_sandboxes : Std.U16),
    ((state_valid = false ∨ create_valid = false ∨ startup_deadline_ms ≤ now_ms) →
      check_allocation_input state_valid create_valid options_len max_options_bytes
        startup_deadline_ms now_ms sandboxes_len max_sandboxes =
        ok (core.result.Result.Err DecisionError.Invalid)) ∧
    ((state_valid = true ∧ create_valid = true ∧
      options_len.val ≤ max_options_bytes.val ∧
      ¬(startup_deadline_ms ≤ now_ms) ∧
      sandboxes_len.val ≥ max_sandboxes.val) →
      check_allocation_input state_valid create_valid options_len max_options_bytes
        startup_deadline_ms now_ms sandboxes_len max_sandboxes =
        ok (core.result.Result.Err DecisionError.Capacity))

/-- Successful session number reservation strictly advances both highwaters by 1 and preserves
overflow-free future destroy capacity for every live session plus the newly allocated one. -/
@[qedup.spec id := "reserve_allocation_numbers_monotone_and_safe", root := "sandproof_center_core::decision::reserve_allocation_numbers"]
def ReserveAllocationNumbersMonotoneAndSafe : Prop :=
  ∀ (shw ohw live snum onum : Std.U64),
    reserve_allocation_numbers shw ohw live = ok (core.result.Result.Ok (snum, onum)) →
      snum.val = shw.val + 1 ∧
      onum.val = ohw.val + 1 ∧
      onum.val + live.val + 1 ≤ Std.U64.max

end Proofs.Units.CenterCore.ValidityProof
