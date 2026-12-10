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
  intro w actor sid gen rec hGet hRunning hNeGen
  unfold handle_file_write
  rw [hGet, bind_tc_ok]
  dsimp only
  rw [hRunning]
  simp [core.cmp.PartialEq.ne.trait_default, core.cmp.PartialEq.ne.default,
    Phase.Insts.CoreCmpPartialEqPhase.eq, Phase.read_discriminant, bind_tc_ok,
    bne_iff_ne, hNeGen]

end Proofs.Units.ControllerCore.AccessGate
