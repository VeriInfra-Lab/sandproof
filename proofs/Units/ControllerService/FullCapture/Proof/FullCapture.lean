import Qedup
import Proofs.Units.ControllerService.FullCapture.Contract

namespace Proofs.Units.ControllerService.FullCapture

open scoped Classical
open Aeneas Aeneas.Std Result
open Extracted.SandproofControllerService
open Extracted.SandproofControllerService.sandbox_controller_core.model
open Extracted.SandproofControllerService.sandbox_controller_core.ids
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.claim
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.end
open Extracted.SandproofControllerService.controller.lifecycle_inbox.source_work.full.unloaded

@[qedup.proof of := PermitsProtectedDispatchBlocksNonterminalTeardown]
theorem permits_protected_dispatch_blocks_nonterminal_teardown_ok :
    PermitsProtectedDispatchBlocksNonterminalTeardown := by
  intro s e g v slot
  simp [permits_protected_dispatch, bind_tc_ok]

@[qedup.proof of := PermitsProtectedDispatchAllowsTerminalStop]
theorem permits_protected_dispatch_allows_terminal_stop_ok :
    PermitsProtectedDispatchAllowsTerminalStop := by
  intro cmd unfinished_capture
  cases cmd <;> cases unfinished_capture <;>
    simp [permits_protected_dispatch, bind_tc_ok]

@[qedup.proof of := PermitsCaptureAfterEndBlocksFreezeAndSeal]
theorem permits_capture_after_end_blocks_freeze_and_seal_ok :
    PermitsCaptureAfterEndBlocksFreezeAndSeal := by
  intro cmd completed endRec
  cases cmd <;> cases endRec with
  | none =>
    simp [permits_capture_after_end, core.option.Option.is_none,
      core.option.Option.is_some, bind_tc_ok]
  | some cer =>
    cases completed <;> cases cer <;>
      simp [permits_capture_after_end, core.option.Option.is_none,
        core.option.Option.is_some, bind_tc_ok]

private theorem row_ready_for_unloaded_total
    (row : SandboxRecord) (op : OperationId) (plan : OperationPlan) :
    ∃ b : Bool, row_ready_for_unloaded row op plan = ok b := by
  cases ht : row.terminal
  · by_cases hp : row.phase = Phase.Paused
    · cases hvm : row.current_vm with
      | some _ => exact ⟨false, by simp [row_ready_for_unloaded, ht, hp, hvm,
          sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
          core.option.Option.is_none, bind_tc_ok]⟩
      | none =>
        cases hop : row.current_operation with
        | none => exact ⟨false, by simp [row_ready_for_unloaded, ht, hp, hvm, hop,
            sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
            core.option.Option.is_none, core.option.Option.is_some_and, bind_tc_ok]⟩
        | some cur =>
          by_cases hid : cur.id = op
          · cases hds : row.durable_snapshot <;> cases hts : plan.target_snapshot
            · cases hcap : plan.capture with
              | none => exact ⟨false, by simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hcap,
                  sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                  core.option.Option.is_none, core.option.Option.is_some_and,
                  row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                  sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                  core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                  bind_tc_ok]⟩
              | some cap =>
                exact ⟨decide (cap.commit_val = CaptureHandoffCommitTag.registered ∧
                    cap.eligibility_val = CaptureHandoffEligibilityTag.recoverable ∧
                    cap.unload_source = true),
                  by simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hcap,
                    sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                    core.option.Option.is_none, core.option.Option.is_some_and,
                    row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                    sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                    core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                    P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once,
                    sandbox_controller_core.capture.CaptureHandoff.may_stop_original,
                    bind_tc_ok]⟩
            · exact ⟨false, by simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts,
                sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                core.option.Option.is_none, core.option.Option.is_some_and,
                row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                core.option.Option.Insts.CoreCmpPartialEqOption.eq, bind_tc_ok]⟩
            · exact ⟨false, by simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts,
                sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                core.option.Option.is_none, core.option.Option.is_some_and,
                row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                core.option.Option.Insts.CoreCmpPartialEqOption.eq, bind_tc_ok]⟩
            · rename_i r1 r2
              by_cases hsnap : r1 = r2
              · cases hcap : plan.capture with
                | none => exact ⟨false, by simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hsnap, hcap,
                    sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                    core.option.Option.is_none, core.option.Option.is_some_and,
                    row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                    sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                    core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                    sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
                    bind_tc_ok]⟩
                | some cap =>
                  exact ⟨decide (cap.commit_val = CaptureHandoffCommitTag.registered ∧
                      cap.eligibility_val = CaptureHandoffEligibilityTag.recoverable ∧
                      cap.unload_source = true),
                    by simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hsnap, hcap,
                      sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                      core.option.Option.is_none, core.option.Option.is_some_and,
                      row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                      sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                      core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                      sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
                      P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once,
                      sandbox_controller_core.capture.CaptureHandoff.may_stop_original,
                      bind_tc_ok]⟩
              · exact ⟨false, by simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hsnap,
                  sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                  core.option.Option.is_none, core.option.Option.is_some_and,
                  row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                  sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                  core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                  sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
                  bind_tc_ok]⟩
          · exact ⟨false, by simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid,
              sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
              core.option.Option.is_none, core.option.Option.is_some_and,
              row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
              sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
              bind_tc_ok]⟩
    · exact ⟨false, by simp [row_ready_for_unloaded, ht, hp,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, bind_tc_ok]⟩
  · exact ⟨false, by simp [row_ready_for_unloaded, ht]⟩

@[qedup.proof of := RowReadyForUnloadedIff]
theorem row_ready_for_unloaded_iff_ok : RowReadyForUnloadedIff := by
  intro row op plan
  cases ht : row.terminal
  · by_cases hp : row.phase = Phase.Paused
    · cases hvm : row.current_vm with
      | some v =>
        simp [row_ready_for_unloaded, ht, hp, hvm,
          sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
          core.option.Option.is_none, bind_tc_ok]
      | none =>
        cases hop : row.current_operation with
        | none =>
          simp [row_ready_for_unloaded, ht, hp, hvm, hop,
            sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
            core.option.Option.is_none, core.option.Option.is_some_and, bind_tc_ok]
        | some cur =>
          by_cases hid : cur.id = op
          · cases hds : row.durable_snapshot <;> cases hts : plan.target_snapshot
            · cases hcap : plan.capture with
              | none =>
                simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hcap,
                  sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                  core.option.Option.is_none, core.option.Option.is_some_and,
                  row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                  sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                  core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                  bind_tc_ok]
              | some cap =>
                simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hcap,
                  sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                  core.option.Option.is_none, core.option.Option.is_some_and,
                  row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                  sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                  core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                  P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once,
                  sandbox_controller_core.capture.CaptureHandoff.may_stop_original,
                  bind_tc_ok]
            · simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts,
                sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                core.option.Option.is_none, core.option.Option.is_some_and,
                row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                core.option.Option.Insts.CoreCmpPartialEqOption.eq, bind_tc_ok]
            · simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts,
                sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                core.option.Option.is_none, core.option.Option.is_some_and,
                row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                core.option.Option.Insts.CoreCmpPartialEqOption.eq, bind_tc_ok]
            · rename_i r1 r2
              by_cases hsnap : r1 = r2
              · cases hcap : plan.capture with
                | none =>
                  simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hsnap, hcap,
                    sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                    core.option.Option.is_none, core.option.Option.is_some_and,
                    row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                    sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                    core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                    sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
                    bind_tc_ok]
                | some cap =>
                  simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hsnap, hcap,
                    sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                    core.option.Option.is_none, core.option.Option.is_some_and,
                    row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                    sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                    core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                    sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
                    P.Insts.CoreOpsFunctionFnOnceTupleCaptureHandoffBool.call_once,
                    sandbox_controller_core.capture.CaptureHandoff.may_stop_original,
                    bind_tc_ok]
              · simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid, hds, hts, hsnap,
                  sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
                  core.option.Option.is_none, core.option.Option.is_some_and,
                  row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
                  sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
                  core.option.Option.Insts.CoreCmpPartialEqOption.eq,
                  sandbox_controller_core.model.RestoreSource.Insts.CoreCmpPartialEqRestoreSource.eq,
                  bind_tc_ok]
          · simp [row_ready_for_unloaded, ht, hp, hvm, hop, hid,
              sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq,
              core.option.Option.is_none, core.option.Option.is_some_and,
              row_ready_for_unloaded.closure.Insts.CoreOpsFunctionFnOnceTupleOperationBool.call_once,
              sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId.eq,
              bind_tc_ok]
    · simp [row_ready_for_unloaded, ht, hp,
        sandbox_controller_core.model.Phase.Insts.CoreCmpPartialEqPhase.eq, bind_tc_ok]
  · simp [row_ready_for_unloaded, ht]

@[qedup.proof of := RowReadyForUnloadedRequiresPausedStoppedAndCapture]
theorem row_ready_for_unloaded_requires_paused_stopped_and_capture_ok :
    RowReadyForUnloadedRequiresPausedStoppedAndCapture := by
  intro row op plan hNotReady
  rcases row_ready_for_unloaded_total row op plan with ⟨b, hb⟩
  cases b
  · exact hb
  · have hReady := (row_ready_for_unloaded_iff_ok row op plan).mp hb
    rcases hReady with ⟨ht, hp, hvm, _, _, ⟨cap, hcap, _⟩⟩
    rcases hNotReady with hBad | hBad | hBad | hBad
    · exact absurd hBad (by simp [ht])
    · exact absurd hp hBad
    · exact absurd hvm hBad
    · rw [hcap] at hBad; cases hBad

end Proofs.Units.ControllerService.FullCapture
