-- Repository-level external function bridge for `sandproof_protocol`.
-- Re-exports `core.option.Option.Insts.CoreCmpPartialEqOption.eq` from
-- `Extracted.SandboxControllerCore.FunsExternal` to avoid duplicate stdlib definitions
-- when `SandproofProtocol` and `SandboxControllerCore` are imported together in
-- `SystemCompositionV9` (0 axioms, 0 extra definitions).
import Aeneas
import Extracted.SandboxControllerCore.FunsExternal
import Extracted.SandproofProtocol.Types
