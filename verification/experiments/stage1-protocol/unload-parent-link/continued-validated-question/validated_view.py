"""Install the extracted validator over the already checked row and World representations."""
import json
from pathlib import Path

from capture_validator import LIB, row

HERE = Path(__file__).resolve().parent


def modules(capture):
    raw = capture / 'generated'
    pinned = json.loads((HERE / 'inputs.json').read_bytes())['validator']
    if row.work.selection.generated_files(raw) != pinned:
        raise ValueError('different validator compiler output')
    types = (raw / LIB / 'Types.lean').read_bytes()
    marker = ('/-- [' + row.VALIDATE + '::{closure#3}]').encode()
    namespace = ('namespace ' + LIB + '\n').encode()
    end = ('\nend ' + LIB + '\n').encode()
    if types.count(marker) != 1 or not types.endswith(end):
        raise ValueError('unexpected generated closure declarations')
    closures = types[types.index(marker):]
    if closures.count(b'@[reducible]') != 4:
        raise ValueError('expected four validator closure types')
    prefix = (b'import ValidatedRowPorts\nopen Aeneas Aeneas.Std\n' + namespace
              + b'open SandboxModel.Stage1Protocol.UnloadHistory.WorkParent.JointRow\n'
              + b'local notation "controller.lifecycle_inbox.source_work.full.CaptureWork" => Captured\n\n')
    funs = (raw / LIB / 'Funs.lean').read_bytes()
    if funs.count(namespace) != 1:
        raise ValueError('unexpected validator module namespace')
    bindings = (HERE / 'RowBindings.lean.in').read_bytes()
    return {
        f'{LIB}/Types.lean': prefix + closures,
        f'{LIB}/FunsExternal.lean': f'import {LIB}.Types\n'.encode(),
        f'{LIB}/Funs.lean': funs.replace(namespace, namespace + b'\n' + bindings),
    }
