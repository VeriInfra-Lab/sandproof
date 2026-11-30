"""Recapture the transparent history reader in the frozen source-origin profile."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

from preparation import ROOT, SOURCE, STAGE, selected

sys.path.insert(0, str(STAGE))
from formal_runtime import VIRTUAL
from unload_audit_driver import command, digest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'continued-history'))
import sources

INCLUDE = ['sandproof_protocol', 'sandbox_controller_core', 'sandproof_controller_service', 'core::tuple']
ORIGIN = 'crate::controller::lifecycle_inbox::source_work::snapshot::validate_execution_origin'
READER = 'sandproof_controller_service::controller::lifecycle_inbox::source_work::full::continuation::historical_identity'
LIB = 'SandproofSourceOrigin'


def admit(ir, target, rust):
    data = json.loads(ir.read_bytes())
    view = data['translated']
    cfg = view['options']
    if (data['has_errors'] or cfg['start_from'] != [ORIGIN] or cfg['include'] != INCLUDE
            or cfg['opaque'] != ['rusqlite::error::Error']
            or any(cfg[k] for k in ('exclude', 'skip_borrowck', 'no_typecheck', 'monomorphize', 'remove_unused_clauses'))
            or {x['key'] for x in view['target_information']} != {target}):
        raise ValueError('incomplete historical-identity capture')
    stored, = [row for row in view['files'] if row and row['name'].get('Local') == str(SOURCE)]
    if stored['contents'] is None or stored['contents'].encode() != rust:
        raise ValueError('Charon did not embed the selected historical reader source')
    owned = [f for f in view['fun_decls'] if f and f['item_meta']['name'][0].get('Ident', [None])[0] in INCLUDE]
    for f in owned:
        if (f['item_meta']['opacity'] != 'Transparent' or not isinstance(f['body'], dict)
                or 'Structured' not in f['body']):
            raise ValueError('hidden business function in history closure')
    for name, arity in [(READER, 3), (ORIGIN.replace('crate::', 'sandproof_controller_service::'), 4)]:
        path = [{'Ident': [s, 0]} for s in name.split('::')]
        method, = [f for f in owned if f['item_meta']['name'] == path]
        if len(method['signature']['inputs']) != arity:
            raise ValueError('unexpected history entry signature: ' + name)


def check_generated(variant, hashes, normal):
    if (variant not in ('correct', 'same-operation') or set(hashes) != {'Types.lean', 'Funs.lean'}
            or hashes['Types.lean'] != normal['Types.lean'] or (hashes == normal) != (variant == 'correct')):
        raise ValueError('unexpected historical-identity generated variant')


def capture(variant, output, tools, record):
    tools = tools.resolve(strict=True)
    fixed = json.loads((ROOT/'verification/foundations-environment.json').read_bytes())
    charon = tools/'charon/bin/charon'
    aeneas = tools/'bin/aeneas'
    for key, path in [('charon', charon), ('aeneas', aeneas)]:
        if digest(path) != fixed[key]['binary_sha256']:
            raise ValueError('unexpected ' + key + ' executable')
    inventory = sources.frozen(sources.ORIGIN/'inventory.json', sources.ORIGIN_INVENTORY)
    archive = output/'source.tar'
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    subprocess.run(['git', 'archive', '--format=tar', '-o', archive, head], cwd=ROOT, check=True)
    source = output/'source'
    source.mkdir()
    with tarfile.open(archive) as stream:
        stream.extractall(source, filter='data')
    expected = dict(inventory['inputs'])
    for name, checksum in expected.items():
        sources.checked(source/name, checksum)
        sources.checked(ROOT/name, checksum)
    rust = selected((source/SOURCE).read_bytes(), variant)
    (source/SOURCE).write_bytes(rust)
    expected[str(SOURCE)] = hashlib.sha256(rust).hexdigest()
    target = source/'artifacts/extract-target'
    target.mkdir(parents=True)
    env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_BUILD_JOBS='4')
    # Reproduce the upstream source-origin coordinates in a private archive.
    # Lean/Rust runtime directories outside HOME can also be mounted by the caller.
    roots = [tools, *(Path(os.environ[k]).resolve(strict=True) for k in
             ('CARGO_HOME', 'RUSTUP_HOME', 'SANDPROOF_PROOF_RUNTIME_ROOT') if os.environ.get(k))]
    binds = [arg for p in dict.fromkeys(roots) for arg in ('--ro-bind', str(p), str(p))]
    wrapper = ['bwrap', '--ro-bind', '/', '/', '--dev', '/dev', '--proc', '/proc', '--tmpfs', '/tmp',
               '--tmpfs', '/home', '--ro-bind', Path.home(), Path.home(), *binds, '--bind', source, VIRTUAL,
               '--chdir', VIRTUAL, '--setenv', 'CARGO_TARGET_DIR', VIRTUAL/'artifacts/extract-target',
               '--setenv', 'CARGO_NET_OFFLINE', 'true', '--setenv', 'CARGO_BUILD_JOBS', '4',
               '--unsetenv', 'RUSTFLAGS', '--unsetenv', 'CARGO_ENCODED_RUSTFLAGS', '--']
    ir = source/'artifacts/source-origin.llbc'
    flags = [arg for name in INCLUDE for arg in ('--include', name)]
    command(record, env, source, output, 'charon', [*wrapper, charon, 'cargo', '--preset=aeneas',
        '--error-on-warnings', '--sysroot', 'default', *flags, '--start-from', ORIGIN, '--opaque',
        'rusqlite::error::Error', '--dest-file', VIRTUAL/'artifacts'/ir.name, '--', '--manifest-path',
        'controller-service/Cargo.toml', '--lib', '--locked', '--offline', '--target', fixed['target']])
    admit(ir, fixed['target'], rust)
    generated = output/'generated'
    generated.mkdir()
    ir_digest = digest(ir)
    command(record, env, source, output, 'aeneas', [aeneas, '-backend', 'lean', '-abort-on-error',
        '-warnings-as-errors', '-split-files', '-emit-json', '-namespace', 'SandproofSourceOriginRust',
        '-subdir', LIB, '-dest', generated, ir])
    if digest(ir) != ir_digest:
        raise ValueError('IR changed during Aeneas replay')
    for name, checksum in expected.items():
        sources.checked(source/name, checksum)
    hashes = {name: digest(generated/LIB/name) for name in ('Types.lean', 'Funs.lean')}
    normal = inventory['generated']['correct']
    check_generated(variant, hashes, normal)
    record.update(head=head, rust=expected[str(SOURCE)], ir=ir_digest, generated=hashes)
    return {f'{LIB}/{name}': sources.checked(generated/LIB/name, checksum) for name, checksum in hashes.items()}
