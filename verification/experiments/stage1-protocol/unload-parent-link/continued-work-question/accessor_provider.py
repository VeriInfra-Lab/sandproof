"""Read the original #1018 constructor and its swapped-binding extraction."""
import hashlib
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile

from check_plan import binding, check_inventory
from work_input import CTOR_SOURCE, HERE, ROOT, swap_receipt

REVISION = '2bb7a92f5dc61704d906dc81c3425219901fa4ee'
WRONG = 'swap-receipt-bindings'
PROJECTS = {
    'original': ('SourceEndAccessorProof', 211, '0d4610076a5e1e51728308f1d15c3efb8845d1fee173167a6d7f68ebef8047c5'),
    WRONG: ('SourceEndAccessorConstructorWrong', 212, '3803eb9ad7280a2298e0c85c4abc7360b87d2f23ba6c7f2d38842bcc604a82e3'),
}
RUST_NAMES = 'd8579bccdbb4d33cfd2127fa8e7d22db1d91dd4f4daf3b0c66b0d8bcdf3dbc7b'
HISTORY = binding.HISTORY


def checked_rust(directory, variant):
    translated = json.loads((directory/'actual.llbc').read_bytes())['translated']
    paths = sorted({f['name']['Local'] for f in translated['files'] if f and 'Local' in f['name']
                    and not Path(f['name']['Local']).is_absolute()})
    check_inventory(paths, 50, RUST_NAMES)
    with tarfile.open(directory/'source.tar') as bundle:
        for path in paths:
            if bundle.extractfile(path).read() != (ROOT/path).read_bytes():
                raise ValueError('changed Rust input to the original constructor: ' + path)
    expected = (ROOT/CTOR_SOURCE).read_bytes()
    if variant == WRONG:
        expected = swap_receipt(expected)
    embedded, = [f for f in translated['files'] if f and f['name'].get('Local') == str(CTOR_SOURCE)]
    if (directory/'source'/CTOR_SOURCE).read_bytes() != expected or embedded['contents'].encode() != expected:
        raise ValueError('the complete constructor Rust differs from the selected extraction')
    return hashlib.sha256(expected).hexdigest()


def admitted(original, other, project, variant, scratch):
    root, count, checksum = PROJECTS[variant]
    inputs = binding.closure(project, [root + '.lean'], active_view='lakefile.toml')
    check_inventory(inputs, count, checksum)
    files = {n: HISTORY.sources.checked(project/n, h) for n, h in inputs.items()}
    with tempfile.TemporaryDirectory(dir=scratch) as temporary:
        clean = Path(temporary)
        archive = clean/'provider.tar'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, REVISION,
                        'verification', 'scripts', 'tools', 'lean-toolchain', 'lake-manifest.json'],
                       cwd=ROOT, check=True)
        with tarfile.open(archive) as bundle:
            bundle.extractall(clean, filter='data')
        validator = binding.load('recovered_accessor_validator',
                                 clean/HERE.parent.relative_to(ROOT)/'source-end-accessor/validation.py')
        _, reference = validator.current(original, 'original')
        rust = checked_rust(original, 'original')
        raw = reference
        view = 'SourceEndAccessorView.lean'
        if variant == WRONG:
            _, raw = validator.current(other, WRONG)
            validator.same_interfaces(reference, raw, WRONG)
            rust = checked_rust(other, WRONG)
            view = root + '.lean'
        body = validator.parsed(raw['Funs'])[validator.CTOR]
        if files[view].count(body) != 1:
            raise ValueError('expected the complete selected Aeneas constructor in the checked project')
    return files, rust


def normalized(name, data):
    attrs = {
        'SandproofSourceRowSqlSelect/Types.lean': 'continued-source-sql/row-read-attributes.json',
        'SandproofSourceRetentionProviders/Types.lean': 'continued-record-selection/provider-type-attributes.json',
    }
    if name in attrs:
        return HISTORY.views.apply_isolation(data, json.loads((HERE.parent/attrs[name]).read_bytes()))
    if name == 'SandproofSourceRetentionProviders/FunsExternal.lean':
        line = b'import SandproofSourceRetentionProviders.Types\n'
        if data.count(line) != 1:
            raise ValueError('unexpected import for the retained discriminant provider')
        return data.replace(line, b'import RecordProviderDiscriminants\n')
    return data
