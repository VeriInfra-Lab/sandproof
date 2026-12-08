"""Admit the original #1020 capture and the physical #1011 proof inputs it carries."""
import hashlib
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile

from preparation import HERE, ROOT
from projection import check_function_mapping, key_body

REVISION = '072f73feb1629ccd11395875ac3b662f5b3f8937'


def inventory(data):
    encoded = json.dumps(data, separators=(',', ':'), sort_keys=True).encode()
    return hashlib.sha256(encoded).hexdigest()


def admitted_key(directory, output, load):
    with tempfile.TemporaryDirectory(dir=output) as temporary:
        clean = Path(temporary)
        archive = clean/'provider.tar'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, REVISION,
                        'verification', 'scripts', 'tools', 'lean-toolchain', 'lake-manifest.json'],
                       cwd=ROOT, check=True)
        with tarfile.open(archive) as bundle:
            bundle.extractall(clean, filter='data')
        validator = load('continued_record_original_validator',
                         clean/HERE.parent.relative_to(ROOT)/'source-record-projections/validation.py')
        receipt, generated = validator.current(directory, 'original')
    ir = json.loads((directory/'actual.llbc').read_bytes())['translated']
    paths = sorted({f['name']['Local'] for f in ir['files'] if f and 'Local' in f['name']
                    and not Path(f['name']['Local']).is_absolute()})
    profile = json.loads((HERE/'provider-inputs.json').read_bytes())
    if len(paths) != profile['rust_files'] or inventory(paths) != profile['rust_inventory']:
        raise ValueError('changed record-projection Rust input set')
    with tarfile.open(directory/'source.tar') as bundle:
        for name in paths:
            if bundle.extractfile(name).read() != (ROOT/name).read_bytes():
                raise ValueError('record-projection Rust input changed: ' + name)
    full = 'controller-service/src/controller/lifecycle_inbox/source_work/full.rs'
    functions = json.loads((directory/'generated/translation.json').read_bytes())['functions']
    check_function_mapping(ir['fun_decls'], functions,
                           'sandproof_controller_service::controller::lifecycle_inbox::source_work::full::key',
                           'SandproofSourceRecordProjections', full)
    current = (ROOT/full).read_bytes()
    embedded, = [f for f in ir['files'] if f and f['name'].get('Local') == full]
    # The admitted old provider staged extra methods in its extract-only wrapper.
    # In either case the unmodified production key declaration must occur once.
    start = current.index(b'\nfn key(') + 1
    end = current.index(b'\n}', start) + 2
    if embedded['contents'].encode().count(current[start:end]) != 1:
        raise ValueError('the staged Rust full::key differs from this checkout')
    key_body(generated['Funs'])
    return generated['Funs'], dict(source=receipt['source'], rust_files=len(paths))


def checked_project(project, closure, checked):
    profile = json.loads((HERE/'provider-inputs.json').read_bytes())
    files = closure(project, [profile['root'] + '.lean'], active_view='lakefile.toml')
    if len(files) != profile['files'] or inventory(files) != profile['inventory']:
        raise ValueError('expected the complete unchanged saved-question proof closure')
    return {name: checked(project/name, checksum) for name, checksum in files.items()}
