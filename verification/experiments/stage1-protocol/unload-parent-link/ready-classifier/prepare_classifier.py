"""Materialize the classifier and common parent from their original generated files."""
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'ready-transaction'))
from prepare_outer import additions, chunks

MODULE = 'SandproofReadyClassifier'
HEADER = '''import ReadySuccessfulSelection
import SandproofStandardRecord.Funs

open Aeneas Aeneas.Std Result ControlFlow Error
set_option linter.dupNamespace false
set_option linter.unusedVariables false
open SandproofUnloadBaseSnapshot
open SandboxModel.Stage1Protocol.InboxOriginBinding.ParentBridge
namespace SandproofReadyClassifier
'''


def generated_classifier(base, classifier):
    pins = json.loads((HERE / 'generated-inputs.json').read_bytes())
    if base.name != 'SandproofUnloadBaseSnapshot' or classifier.name != MODULE:
        raise ValueError('expected the actual base and classifier views')
    def pages(folder, key, file):
        return chunks(folder, file, pins[key])

    source_types = pages(classifier, 'classifier', 'Types.lean')
    source_funs = pages(classifier, 'classifier', 'Funs.lean')
    base_funs = pages(base, 'base', 'Funs.lean')
    types = additions(source_types, pages(base, 'base', 'Types.lean'), base.name, MODULE)
    funs = additions(source_funs, base_funs, base.name, MODULE)
    parent, = [block for block in source_funs if '::snapshot::base_snapshot]:' in block.splitlines()[0]]
    if (len(types) != 4 or '::admission::Lifetime]' not in types[0].splitlines()[0] or len(funs) != 11
            or sum('::snapshot::base_snapshot_readiness]:' in b.splitlines()[0] for b in funs) != 1
            or parent not in base_funs):
        raise ValueError('expected the lifetime, closure carriers, original selector, classifier and same parent')
    return (HEADER + types[0] + '\n' + (HERE / 'Calls.lean.in').read_text() + '\n'
            + ''.join(types[1:]) + ''.join(funs) + '\nvariable [Operations]\n' + parent + 'end ' + MODULE + '\n')
