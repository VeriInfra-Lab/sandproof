"""Bind the twenty-root V3 provider to the current Rust, LLBC and complete Aeneas output."""
import hashlib
import json
from pathlib import Path
import subprocess
import tarfile

from guard_input import HERE, ROOT

INVENTORY = HERE / 'current-caller.json'
DRIVER = 'verification/experiments/capture-handoff/regenerate.sh'
MODULE = 'CaptureCaller/Funs.lean'
MAPPING = 'translation.json'


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def outputs(directory, expected):
    paths = list(directory.rglob('*'))
    if directory.is_symlink() or any(p.is_symlink() or not (p.is_dir() or p.is_file()) for p in paths):
        raise ValueError('expected regular current CaptureCaller outputs')
    names = {p.relative_to(directory).as_posix() for p in paths if p.is_file()}
    if names != set(expected):
        raise ValueError('incomplete or extra current CaptureCaller output')
    result = {}
    for name, checksum in expected.items():
        data = (directory/name).read_bytes()
        if hashlib.sha256(data).hexdigest() != checksum:
            raise ValueError('different current CaptureCaller output: ' + name)
        result[name] = data
    return result


def source_view(data, inventory):
    view = data['translated']
    options = dict(view['options'])
    # The driver writes to a different private destination for each run.
    if not isinstance(options.pop('dest_file'), str):
        raise ValueError('missing CaptureCaller LLBC output path')
    if (data['has_errors'] is not False or view['crate_name'] != 'sandbox_controller_core'
            or options != inventory['options']
            or [t['key'] for t in view['target_information']] != ['x86_64-unknown-linux-gnu']):
        raise ValueError('different current CaptureCaller extraction profile')
    local = []
    for file in view['files']:
        if file is None:
            continue
        name = file['name']['Local']
        if Path(name).is_relative_to('/rustc/library'):
            continue
        local.append((name, file['contents']))
    if sorted(name for name, _ in local) != inventory['embedded']:
        raise ValueError('different embedded local CaptureCaller source set')
    return view, local


def verify(folder, record):
    inventory = json.loads(INVENTORY.read_bytes())
    source = folder/'source'
    log = folder/'capture-caller.log'
    if record['commands'] != [dict(argv=['bash', DRIVER, 'caller'], cwd=str(source), exit_code=0,
                                   log=str(log), log_sha256=digest(log))]:
        raise ValueError('expected the successful original CaptureCaller generator command')
    archive = folder/'source.tar'
    ir = folder/'caller/capture_handoff.llbc'
    ir_bytes = ir.read_bytes()
    if digest(archive) != record['archive'] or hashlib.sha256(ir_bytes).hexdigest() != record['ir']:
        raise ValueError('changed original CaptureCaller archive or LLBC')
    with archive.open('rb') as stream:
        revision = subprocess.check_output(['git', 'get-tar-commit-id'], stdin=stream, text=True).strip()
    if revision != record['source']:
        raise ValueError('CaptureCaller archive belongs to a different commit')
    data = json.loads(ir_bytes)
    view, local = source_view(data, inventory)
    with tarfile.open(archive) as bundle:
        for name, checksum in inventory['build_inputs'].items():
            if (digest(ROOT/name) != checksum or digest(source/name) != checksum
                    or hashlib.sha256(bundle.extractfile(name).read()).hexdigest() != checksum):
                raise ValueError('different current CaptureCaller build input: ' + name)
    for name, contents in local:
        if contents is None or hashlib.sha256(contents.encode()).hexdigest() != inventory['build_inputs'][name]:
            raise ValueError('different embedded CaptureCaller Rust: ' + name)
    if digest(archive) != record['archive']:
        raise ValueError('CaptureCaller archive changed during source readback')
    return outputs(folder/'caller/lean', inventory['generated']), view


def read(folder):
    path = folder/'result.json'
    receipt = path.read_bytes()
    record = json.loads(receipt)
    inventory = json.loads(INVENTORY.read_bytes())
    if record.get('complete') is not True or record.get('generated') != inventory['generated']:
        raise ValueError('expected the complete current CaptureCaller receipt')
    result = verify(folder, record)
    if path.read_bytes() != receipt:
        raise ValueError('CaptureCaller receipt changed during readback')
    return result
