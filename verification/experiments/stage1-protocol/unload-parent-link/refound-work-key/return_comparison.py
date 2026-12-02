"""Select the recovered-work comparison declarations from the admitted CaptureCaller."""
import json
import re
import sys

from comparison import HERE, MATCH, ROOT, declaration, lemma

sys.path.insert(0, str(HERE.parent / 'continued-work-receipt'))
import current_caller

PREFIX = 'CaptureCallerRust.sandbox_controller_core'
END = 'capture.continuation.'
SCALARS = ('ids.VmId', 'ids.ManifestDigest', 'ids.FsId', 'ids.SnapshotId')
SEAL, FINISH, RECEIPT = [END + n for n in ('CaptureSealEnd', 'CaptureWorkEnd', 'CaptureWorkEndReceipt')]
TYPES = (*SCALARS, 'model.SnapshotManifestRef', SEAL, FINISH, RECEIPT)


def source(folder, checked, expected, head, archive):
    path = folder / 'result.json'
    admitted = path.read_bytes()
    captured, _ = current_caller.read(folder)
    if path.read_bytes() != admitted:
        raise ValueError('CaptureCaller receipt changed during comparison admission')
    record = json.loads(admitted)
    if (record['source'], record['archive']) != (head, archive):
        raise ValueError('receipt comparison and work belong to different source archives')
    types = captured['CaptureCaller/Types.lean'].decode()
    funs = captured['CaptureCaller/Funs.lean'].decode()
    definitions = [declaration(types, name, PREFIX) for name in TYPES]
    for name in TYPES:
        dictionary = name + '.Insts.CoreCmpPartialEq' + name.rsplit('.', 1)[-1]
        definitions.append(declaration(funs, dictionary + '.eq', PREFIX))
        if name == SEAL:
            definitions.append(declaration(funs, dictionary, PREFIX))
    interface = checked(ROOT, 'verification/aeneas/capture-handoff/caller/CaptureCaller/FunsExternal.lean',
                        expected['external']).decode()
    option, = re.findall(r'^def core\.option\.Option\.Insts\.CoreCmpPartialEqOption\.eq\b.*?(?=\n\n)',
                         interface, re.M | re.S)
    arrays = checked(MATCH, 'RequestEquality.lean.in', expected['arrays']).decode()
    receipt = checked(current_caller.HERE, 'RecoveredEndEquality.lean.in', expected['proof']).decode()
    byte_lemmas = ''.join(lemma(arrays, name) for name in ('bytes_eq', 'array_eq'))
    eq_lemmas = ''.join(lemma(receipt, name) for name in ('seal_eq', 'end_eq', 'receipt_eq'))
    page = ('import Aeneas\nopen Aeneas Aeneas.Std Result ControlFlow Error\n' +
            f'namespace {PREFIX}\n' + option + '\n\n' + ''.join(definitions) + f'end {PREFIX}\n' +
            'namespace SandboxModel.Stage1Protocol.SourceWorkMatch.RequestEquality\n' + byte_lemmas +
            'end SandboxModel.Stage1Protocol.SourceWorkMatch.RequestEquality\n' +
            f'open {PREFIX} capture.continuation\nnamespace SandboxModel.Stage1Protocol.UnloadHistory.EndComparison\n' +
            eq_lemmas + 'end SandboxModel.Stage1Protocol.UnloadHistory.EndComparison\n')
    return page.encode(), record['ir']
