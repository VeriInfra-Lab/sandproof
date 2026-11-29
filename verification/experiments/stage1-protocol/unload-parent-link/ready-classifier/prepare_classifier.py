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


PROOFS = {
    'ReadyClassifierBinding': ('same_reader',),
    'ReadyClassifierDecisions': ('intent_compare', 'plain_classification'),
    'ReadyClassifierOrigin': ('source_origin',),
    'ReadyClassifierPolicy': ('incarnation_compare', 'classifier_contract', 'successful_fill_decision'),
    'ReadyClassifierWitnesses': ('Witness.equal_refused', 'Witness.equal_pending', 'Witness.deadline_inputs',
                                 'Witness.last_source_inputs', 'Witness.witness_current_rows', 'Witness.superseded_source',
                                 'Witness.conforms_source', 'Witness.rejects_wrong_result'),
}
ROOT_MODULE = 'ReadyClassifierWitnesses'
OPTION_PROVIDER = ('verification/experiments/stage1-protocol/protocol-record/standard-read/'
                   'generated/SandproofStandardRecord/')


def extend(project, base, classifier):
    import re
    from capture_outer import digest
    from tools.acceptance_receipts import write_json
    from tools.proof_batch import closure

    plan = json.loads((project / 'outer-plan.json').read_bytes())
    if plan['root'] != 'ReadySuccessfulSelection' or plan['files'] != closure(
            project, [plan['root'] + '.lean'], active_view='lakefile.toml'):
        raise ValueError('expected the exact successful selection reader')
    files = {'ReadyClassifierSource': generated_classifier(base, classifier)}
    for module, names in PROOFS.items():
        proof = (HERE / (module + '.lean.in')).read_text()
        if re.findall(r'^#audit_controller_proof (\S+)$', proof, re.M) != [
                'SandboxModel.Stage1Protocol.ReadyClassifier.' + n for n in names]:
            raise ValueError('missing or reordered classifier audit: ' + module)
        files[module] = proof
    for module, source in files.items():
        with (project / (module + '.lean')).open('x') as stream:
            stream.write(source)
    with (project / 'lakefile.toml').open('a') as lake:
        for module in files:
            lake.write(f'\n[[lean_lib]]\nname = "{module}"\n')
    roots = closure(project, [ROOT_MODULE + '.lean'], active_view='lakefile.toml')
    added = [module + '.lean' for module in files]
    added.extend(OPTION_PROVIDER + f for f in ('Funs.lean', 'FunsExternal.lean'))
    if roots != plan['files'] | {n: digest(project / n) for n in added}:
        raise ValueError('new classifier root includes unexpected sources or omits existing proof inputs')
    write_json(project / 'classifier-plan.json', dict(root=ROOT_MODULE, source=plan['source'], tree=plan['tree'], files=roots))
    return roots
