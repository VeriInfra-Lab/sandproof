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

/-- Exact iff characterization of `check_center_bounds`: returns `true` iff all core capacity
bounds, positive platform resources, non-empty node/tenant tables, bounded state size, and
overflow-free destroy highwater hold. -/
@[qedup.spec id := "check_center_bounds_sound", root := "sandproof_center_core::validation::check_center_bounds"]
def CheckCenterBoundsSound : Prop :=
  ∀ (b : Bounds) (platform_positive : Bool)
    (nodes_len tenants_len sandboxes_len required_bytes : Std.Usize)
    (operation_highwater future_live : Std.U64),
    check_center_bounds b platform_positive nodes_len tenants_len sandboxes_len
      required_bytes operation_highwater future_live = ok true ↔
      (1 ≤ b.max_nodes.val ∧ b.max_nodes.val ≤ 256 ∧
       1 ≤ b.max_templates_per_node.val ∧ b.max_templates_per_node.val ≤ 1024 ∧
       1 ≤ b.max_sandboxes.val ∧ b.max_sandboxes.val ≤ 4096 ∧
       3 ≤ b.operations_per_sandbox.val ∧ b.operations_per_sandbox.val ≤ 128 ∧
       1 ≤ b.max_options_bytes.val ∧ b.max_options_bytes.val ≤ 65536 ∧
       b.result_retention_ms.val > 0 ∧
       platform_positive = true ∧
       0 < nodes_len.val ∧ nodes_len.val ≤ b.max_nodes.val ∧
       0 < tenants_len.val ∧ tenants_len.val ≤ b.max_sandboxes.val ∧
       sandboxes_len.val ≤ b.max_sandboxes.val ∧
       required_bytes.val ≤ 16 * 1024 * 1024 ∧
       operation_highwater.val + future_live.val ≤ Std.U64.max)

/-- Highwater overflow is always rejected by `check_center_bounds`. -/
@[qedup.spec id := "check_center_bounds_rejects_highwater_overflow", root := "sandproof_center_core::validation::check_center_bounds"]
def CheckCenterBoundsRejectsHighwaterOverflow : Prop :=
  ∀ (b : Bounds) (platform_positive : Bool)
    (nodes_len tenants_len sandboxes_len required_bytes : Std.Usize)
    (operation_highwater future_live : Std.U64),
    operation_highwater.val + future_live.val > Std.U64.max →
    check_center_bounds b platform_positive nodes_len tenants_len sandboxes_len
      required_bytes operation_highwater future_live = ok false

/-- Allocation input validation rejects invalid state/create/options/deadline with `Invalid`, full
sandbox tables with `Capacity`, and permits admission iff all guards hold. -/
@[qedup.spec id := "check_allocation_input_guards", root := "sandproof_center_core::decision::check_allocation_input"]
def CheckAllocationInputGuards : Prop :=
  ∀ (state_valid create_valid : Bool) (options_len : Std.Usize) (max_options_bytes : Std.U32)
    (startup_deadline_ms now_ms : Std.U64) (sandboxes_len : Std.Usize) (max_sandboxes : Std.U16),
    ((state_valid = false ∨ create_valid = false ∨
      options_len.val > max_options_bytes.val ∨ startup_deadline_ms ≤ now_ms) →
      check_allocation_input state_valid create_valid options_len max_options_bytes
        startup_deadline_ms now_ms sandboxes_len max_sandboxes =
        ok (core.result.Result.Err DecisionError.Invalid)) ∧
    ((state_valid = true ∧ create_valid = true ∧
      options_len.val ≤ max_options_bytes.val ∧
      ¬(startup_deadline_ms ≤ now_ms) ∧
      sandboxes_len.val ≥ max_sandboxes.val) →
      check_allocation_input state_valid create_valid options_len max_options_bytes
        startup_deadline_ms now_ms sandboxes_len max_sandboxes =
        ok (core.result.Result.Err DecisionError.Capacity)) ∧
    (check_allocation_input state_valid create_valid options_len max_options_bytes
        startup_deadline_ms now_ms sandboxes_len max_sandboxes =
        ok (core.result.Result.Ok ()) ↔
      (state_valid = true ∧
       create_valid = true ∧
       options_len.val ≤ max_options_bytes.val ∧
       now_ms.val < startup_deadline_ms.val ∧
       sandboxes_len.val < max_sandboxes.val))

/-- Exact iff characterization of `reserve_allocation_numbers`: succeeds with `(snum, onum)` iff
both highwaters increment by 1 without overflow and `onum + live + 1 ≤ Std.U64.max`, and rejects
with `DecisionError.Exhausted` iff any increment or the future highwater bound overflows. -/
@[qedup.spec id := "reserve_allocation_numbers_monotone_and_safe", root := "sandproof_center_core::decision::reserve_allocation_numbers"]
def ReserveAllocationNumbersMonotoneAndSafe : Prop :=
  ∀ (shw ohw live : Std.U64),
    (∀ (snum onum : Std.U64),
      reserve_allocation_numbers shw ohw live = ok (core.result.Result.Ok (snum, onum)) ↔
        (snum.val = shw.val + 1 ∧
         onum.val = ohw.val + 1 ∧
         onum.val + live.val + 1 ≤ Std.U64.max)) ∧
    (reserve_allocation_numbers shw ohw live =
      ok (core.result.Result.Err DecisionError.Exhausted) ↔
        (shw.val + 1 > Std.U64.max ∨
         ohw.val + 1 > Std.U64.max ∨
         ohw.val + live.val + 2 > Std.U64.max))

/-- Exact iff characterization of `check_node_entry_valid`: a node registration is valid iff
deployment, uniqueness, positive limit, nonzero bounded retention slots, bounded unique templates,
compatible protocol when accepting, and node reservation within limit all hold. -/
@[qedup.spec id := "check_node_entry_valid_iff", root := "sandproof_center_core::validation::check_node_entry_valid"]
def CheckNodeEntryValidIff : Prop :=
  ∀ (deployment_matches node_id_unique limit_positive : Bool)
    (retention_slots max_sandboxes : Std.U16)
    (templates_len : Std.Usize) (max_templates_per_node : Std.U16)
    (templates_unique protocol_matches accepting reserved_fits_limit : Bool),
    check_node_entry_valid deployment_matches node_id_unique limit_positive
      retention_slots max_sandboxes templates_len max_templates_per_node
      templates_unique protocol_matches accepting reserved_fits_limit = ok true ↔
      (deployment_matches = true ∧
       node_id_unique = true ∧
       limit_positive = true ∧
       0 < retention_slots.val ∧
       retention_slots.val ≤ max_sandboxes.val ∧
       templates_len.val ≤ max_templates_per_node.val ∧
       templates_unique = true ∧
       (protocol_matches = true ∨ accepting = false) ∧
       reserved_fits_limit = true)

/-- Fail-closed rejection for `check_node_entry_valid`: violating any node registration guard
(including protocol mismatch while accepting or out-of-range retention/templates) yields `false`. -/
@[qedup.spec id := "check_node_entry_valid_fail_closed", root := "sandproof_center_core::validation::check_node_entry_valid"]
def CheckNodeEntryValidFailClosed : Prop :=
  ∀ (deployment_matches node_id_unique limit_positive : Bool)
    (retention_slots max_sandboxes : Std.U16)
    (templates_len : Std.Usize) (max_templates_per_node : Std.U16)
    (templates_unique protocol_matches accepting reserved_fits_limit : Bool),
    (deployment_matches = false ∨
     node_id_unique = false ∨
     limit_positive = false ∨
     retention_slots.val = 0 ∨
     retention_slots.val > max_sandboxes.val ∨
     templates_len.val > max_templates_per_node.val ∨
     templates_unique = false ∨
     (protocol_matches = false ∧ accepting = true) ∨
     reserved_fits_limit = false) →
    check_node_entry_valid deployment_matches node_id_unique limit_positive
      retention_slots max_sandboxes templates_len max_templates_per_node
      templates_unique protocol_matches accepting reserved_fits_limit = ok false

/-- Exact iff characterization of `check_tenant_entry_valid`: a tenant budget entry is valid iff
its limit is positive, tenant ID is unique, and its reservations fit within its limit. -/
@[qedup.spec id := "check_tenant_entry_valid_iff", root := "sandproof_center_core::validation::check_tenant_entry_valid"]
def CheckTenantEntryValidIff : Prop :=
  ∀ (limit_positive tenant_unique reserved_fits_limit : Bool),
    check_tenant_entry_valid limit_positive tenant_unique reserved_fits_limit = ok true ↔
      (limit_positive = true ∧ tenant_unique = true ∧ reserved_fits_limit = true)

/-- Exact iff characterization of `check_state_validity_gates`: overall center state validity holds
iff bounds, lanes, nodes, tenants, platform reservation fit, and lifecycle all pass. -/
@[qedup.spec id := "check_state_validity_gates_iff", root := "sandproof_center_core::validation::check_state_validity_gates"]
def CheckStateValidityGatesIff : Prop :=
  ∀ (bounds_ok lanes_ok nodes_ok tenants_ok platform_fits lifecycle_ok : Bool),
    check_state_validity_gates bounds_ok lanes_ok nodes_ok tenants_ok platform_fits
      lifecycle_ok = ok true ↔
      (bounds_ok = true ∧ lanes_ok = true ∧ nodes_ok = true ∧
       tenants_ok = true ∧ platform_fits = true ∧ lifecycle_ok = true)

/-- Fail-closed rejection for `check_state_validity_gates`: any failing validity gate forces
`false`. -/
@[qedup.spec id := "check_state_validity_gates_fail_closed", root := "sandproof_center_core::validation::check_state_validity_gates"]
def CheckStateValidityGatesFailClosed : Prop :=
  ∀ (bounds_ok lanes_ok nodes_ok tenants_ok platform_fits lifecycle_ok : Bool),
    (bounds_ok = false ∨ lanes_ok = false ∨ nodes_ok = false ∨
     tenants_ok = false ∨ platform_fits = false ∨ lifecycle_ok = false) →
    check_state_validity_gates bounds_ok lanes_ok nodes_ok tenants_ok platform_fits
      lifecycle_ok = ok false

/-- Quota enforcement in `allocate_session`: violating either platform or tenant quota rejects with
`DecisionError.Capacity`, and allocation proceeds iff both quotas fit. -/
@[qedup.spec id := "check_allocation_quotas_enforced", root := "sandproof_center_core::decision::check_allocation_quotas"]
def CheckAllocationQuotasEnforced : Prop :=
  ∀ (platform_fits tenant_fits : Bool),
    ((platform_fits = false ∨ tenant_fits = false) →
      check_allocation_quotas platform_fits tenant_fits =
        ok (core.result.Result.Err DecisionError.Capacity)) ∧
    (check_allocation_quotas platform_fits tenant_fits =
      ok (core.result.Result.Ok ()) ↔
      (platform_fits = true ∧ tenant_fits = true))

/-- Exact iff characterization of `check_node_candidate_ready`: a node is registered-ready iff
required identity, role, accepting mode, strictly fresh health (`now_ms < healthy_until_ms`),
protocol version, and template presence all hold. -/
@[qedup.spec id := "check_node_candidate_ready_iff", root := "sandproof_center_core::decision::check_node_candidate_ready"]
def CheckNodeCandidateReadyIff : Prop :=
  ∀ (required_matches role_matches accepting : Bool)
    (healthy_until_ms now_ms : Std.U64)
    (protocol_matches has_template : Bool),
    check_node_candidate_ready required_matches role_matches accepting
      healthy_until_ms now_ms protocol_matches has_template = ok true ↔
      (required_matches = true ∧
       role_matches = true ∧
       accepting = true ∧
       now_ms.val < healthy_until_ms.val ∧
       protocol_matches = true ∧
       has_template = true)

/-- Fail-closed rejection for `check_node_candidate_ready`: stale health
(`healthy_until_ms ≤ now_ms`), wrong protocol, non-accepting mode, or missing template/role/node
is always rejected with `false`. -/
@[qedup.spec id := "check_node_candidate_ready_rejects_stale_or_unready", root := "sandproof_center_core::decision::check_node_candidate_ready"]
def CheckNodeCandidateReadyRejectsStaleOrUnready : Prop :=
  ∀ (required_matches role_matches accepting : Bool)
    (healthy_until_ms now_ms : Std.U64)
    (protocol_matches has_template : Bool),
    (required_matches = false ∨
     role_matches = false ∨
     accepting = false ∨
     healthy_until_ms.val ≤ now_ms.val ∨
     protocol_matches = false ∨
     has_template = false) →
    check_node_candidate_ready required_matches role_matches accepting
      healthy_until_ms now_ms protocol_matches has_template = ok false

/-- Exact iff characterization of `check_node_candidate_eligible`: a node is eligible for
selection iff it is registered-ready, has an available retention lane, fits physical free
resources, and its post-allocation reservations fit its node limit. -/
@[qedup.spec id := "check_node_candidate_eligible_iff", root := "sandproof_center_core::decision::check_node_candidate_eligible"]
def CheckNodeCandidateEligibleIff : Prop :=
  ∀ (registered_ready has_lane fits_free reserved_fits_limit : Bool),
    check_node_candidate_eligible registered_ready has_lane fits_free reserved_fits_limit =
      ok true ↔
      (registered_ready = true ∧
       has_lane = true ∧
       fits_free = true ∧
       reserved_fits_limit = true)

/-- Exact classification of empty node selection errors: if any registered-ready node existed,
failure is `DecisionError.Capacity`; otherwise it is `DecisionError.Unavailable`. -/
@[qedup.spec id := "decide_select_node_empty_error_classification", root := "sandproof_center_core::decision::decide_select_node_empty_error"]
def DecideSelectNodeEmptyErrorClassification : Prop :=
  ∀ (any_available : Bool),
    (any_available = true →
      decide_select_node_empty_error any_available = ok DecisionError.Capacity) ∧
    (any_available = false →
      decide_select_node_empty_error any_available = ok DecisionError.Unavailable)

end Proofs.Units.CenterCore.ValidityProof
