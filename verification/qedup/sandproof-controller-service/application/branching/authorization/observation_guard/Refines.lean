import Qc99e54f69f80d5e4.Generated
import Qc99e54f69f80d5e4.Spec

namespace Qc99e54f69f80d5e4

theorem recheck_exact (request center kind parent port : Bool) :
    Qc99e54f69f80d5e4Rust.application.branching.authorization.observation_guard.metadata_matches
      (request, center, kind, parent, port) =
        Aeneas.Std.Result.ok (expected request center kind parent port) := by
  cases request <;> cases center <;> cases kind <;> cases parent <;> cases port <;> rfl

end Qc99e54f69f80d5e4
