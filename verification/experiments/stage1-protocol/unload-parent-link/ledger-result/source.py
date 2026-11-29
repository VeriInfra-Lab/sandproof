"""Connect the original #772 ledger reader to the current installed provider."""
from pathlib import Path
import re
import subprocess

HERE = Path(__file__).resolve().parent
STAGE = HERE.parents[1]
ROOT = STAGE.parents[2]
ORIGINAL = '9ce0d22bb69d2dcae9d0033a1beb873051a2a7ae'
SOURCE = 'controller-service/src/controller/lifecycle_inbox/readiness/snapshot.rs'
NAMESPACE = 'SandproofUnloadOriginalLedger'


def original(relative):
    return subprocess.check_output(['git', 'show', ORIGINAL + ':' + relative], cwd=ROOT)


def ledger_view(stem, data):
    marker = ('namespace ' + NAMESPACE + '\n').encode()
    if data.count(marker) != 1:
        raise ValueError('wrong original ledger namespace')
    params = b'\nvariable [Representations]' + (b' [Calls]' if stem == 'Funs' else b'') + b'\n'
    data = data.replace(marker, marker + params)
    if stem == 'Funs':
        return data
    if stem != 'Types' or data.count(b'@[discriminant isize, rust_type') != 6 or data.count(b'@[discriminant isize]\n') != 1:
        raise ValueError('unreviewed ledger type attributes')
    return data.replace(b'@[discriminant isize, rust_type', b'@[rust_type').replace(b'@[discriminant isize]\n', b'')


def check_rust(current):
    body = rb'(?ms)^fn original_result\b.*?^\}\n'
    expected = re.findall(body, original(SOURCE))
    if len(expected) != 1 or expected != re.findall(body, current):
        raise ValueError('original_result Rust function changed')


def ledger_source(project):
    path = STAGE/'unload-base-provenance/extraction/ledger'/NAMESPACE
    for stem in ('Funs', 'Types'):
        file = path/(stem + '.lean')
        data = original(str(file.relative_to(ROOT)))
        if data != file.read_bytes():
            raise ValueError('original ledger extraction changed: ' + stem)
        if ledger_view(stem, data) != (project/NAMESPACE/file.name).read_bytes():
            raise ValueError('changed installed ledger reader: ' + stem)
    check_rust((ROOT/SOURCE).read_bytes())
