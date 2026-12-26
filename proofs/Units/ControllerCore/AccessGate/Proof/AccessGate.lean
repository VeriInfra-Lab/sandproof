import Qedup
import Aeneas
import Proofs.Units.ControllerCore.AccessGate.Contract

namespace Proofs.Units.ControllerCore.AccessGate

open Aeneas Aeneas.Std Result
open Extracted.SandboxControllerCore
open Extracted.SandboxControllerCore.auxiliary
open Extracted.SandboxControllerCore.model

@[qedup.proof of := HandleFileWriteRejectsNonRunning]
theorem handle_file_write_rejects_non_running_ok :
    HandleFileWriteRejectsNonRunning := by
  intro w actor sid gen rec hGet hNotRunning
  unfold handle_file_write
  rw [hGet, bind_tc_ok]
  dsimp only
  cases hp : rec.phase
  · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · exact absurd hp hNotRunning
  · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
      Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]

@[qedup.proof of := HandleFileWriteRejectsWrongGeneration]
theorem handle_file_write_rejects_wrong_generation_ok :
    HandleFileWriteRejectsWrongGeneration := by
  intro w actor sid gen rec hGet hRunning hNonTerm hNeGen
  unfold handle_file_write
  rw [hGet, bind_tc_ok]
  dsimp only
  rw [hRunning]
  simp [hNonTerm, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok,
    bne_iff_ne, hNeGen]

private theorem phase_ne_running_or_terminal_gate {α : Type} (rec : SandboxRecord)
    (hBad : rec.phase ≠ Phase.Running ∨ rec.terminal = true)
    (k : Result (core.result.Result α AuxiliaryReject)) :
    (do
      let b ← core.cmp.PartialEq.ne.trait_default
        Phase.Insts.CoreCmpPartialEqPhase rec.phase Phase.Running
      if b then ok (core.result.Result.Err AuxiliaryReject.WrongPhase)
      else if rec.terminal then ok (core.result.Result.Err AuxiliaryReject.WrongPhase)
      else k) = ok (core.result.Result.Err AuxiliaryReject.WrongPhase) := by
  rcases hBad with hNotRunning | hTerm
  · cases hp : rec.phase
    · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
    · exact absurd hp hNotRunning
    · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
    · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
    · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
    · simp [hp, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]
  · cases hp : rec.phase <;>
      simp [hp, hTerm, core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
        Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok]

@[qedup.proof of := HandleFileReadRejectsNonRunningOrTerminal]
theorem handle_file_read_rejects_non_running_or_terminal_ok :
    HandleFileReadRejectsNonRunningOrTerminal := by
  intro w actor sid gen rec hGet hBad
  unfold handle_file_read
  rw [hGet, bind_tc_ok]
  dsimp only
  exact phase_ne_running_or_terminal_gate rec hBad _

@[qedup.proof of := HandleFileWriteRejectsNonRunningOrTerminal]
theorem handle_file_write_rejects_non_running_or_terminal_ok :
    HandleFileWriteRejectsNonRunningOrTerminal := by
  intro w actor sid gen rec hGet hBad
  unfold handle_file_write
  rw [hGet, bind_tc_ok]
  dsimp only
  exact phase_ne_running_or_terminal_gate rec hBad _

@[qedup.proof of := HandleExecRejectsNonRunningOrTerminal]
theorem handle_exec_rejects_non_running_or_terminal_ok :
    HandleExecRejectsNonRunningOrTerminal := by
  intro w actor sid vm rec hGet hBad
  unfold handle_exec
  rw [hGet, bind_tc_ok]
  dsimp only
  exact phase_ne_running_or_terminal_gate rec hBad _

@[qedup.proof of := HandleIngressRejectsNonRunningOrTerminal]
theorem handle_ingress_rejects_non_running_or_terminal_ok :
    HandleIngressRejectsNonRunningOrTerminal := by
  intro w actor sid vm slot rec hGet hBad
  unfold handle_ingress
  rw [hGet, bind_tc_ok]
  dsimp only
  exact phase_ne_running_or_terminal_gate rec hBad _

@[qedup.proof of := HandleEgressRejectsNonRunningOrTerminal]
theorem handle_egress_rejects_non_running_or_terminal_ok :
    HandleEgressRejectsNonRunningOrTerminal := by
  intro w sid vm slot rec hGet hBad
  unfold egress_admission_gate
  rw [hGet, bind_tc_ok]
  dsimp only
  exact phase_ne_running_or_terminal_gate rec hBad _

end Proofs.Units.ControllerCore.AccessGate
