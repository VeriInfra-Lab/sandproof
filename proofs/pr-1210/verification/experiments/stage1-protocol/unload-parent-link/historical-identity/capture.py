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


CLOSURE_SPAN = b"    Source: '" + str(SOURCE).encode() + b"', lines 56:25-56:53 -/"
READER_SPAN = b"    Source: '" + str(SOURCE).encode() + b"', lines 18:0-59:1 -/"
DECL = b'\ndef\n  controller.lifecycle_inbox.source_work.full.continuation.historical_identity\n'
ID_GUARD = ('              let b4 ←\n'
            '                core.cmp.PartialEq.ne.trait_default\n'
            '                  sandbox_controller_core.ids.OperationId.Insts.CoreCmpPartialEqOperationId\n'
            '                  val.id «local».operation\n'
            '              if b4\n'
            '              then ok none\n'
            '              else\n').encode()


def shifted(data, span, old, new, count):
    if data.count(span) != count:
        raise ValueError('different original source position for historical_identity')
    return data.replace(span, span.replace(old, new))


def split_reader(data):
    if data.count(DECL) != 1:
        raise ValueError('expected the unique historical_identity declaration')
    prefix, decl = data.split(DECL)
    signature, start, rest = decl.partition(b'  := do\n')
    body, stop, tail = rest.partition(b'\n\n/-- ')
    if not start or not stop:
        raise ValueError('incomplete generated history declaration')
    return prefix + DECL + signature + start, body, stop + tail


def check_generated(variant, files, normal):
    if set(files) != {'Types.lean', 'Funs.lean'} or set(files) != set(normal):
        raise ValueError('expected both generated historical-identity files')
    if variant == 'correct':
        if files != normal:
            raise ValueError('different original historical-identity extraction')
        return
    if variant != 'same-operation':
        raise ValueError('unknown historical-identity variant')
    # The Rust mutation inserts one guard line before the ledger closure.
    # Compare without modifying either generated input used by Lean.
    def moved_closure(data, count):
        return shifted(data, CLOSURE_SPAN, b'56:25-56:53', b'57:25-57:53', count)

    if files['Types.lean'] != moved_closure(normal['Types.lean'], 1):
        raise ValueError('changed generated types beyond the single ledger closure span')
    before, correct, after = split_reader(normal['Funs.lean'])
    prefix, wrong, suffix = split_reader(files['Funs.lean'])
    moved = shifted(moved_closure(before, 2), READER_SPAN, b'-59:1', b'-60:1', 1)
    if (prefix != moved or suffix != after or ID_GUARD in correct or wrong.count(ID_GUARD) != 1):
        raise ValueError('expected only the guarded reader body and its associated source spans')


def check_locations(mapping, rust, variant):
    offset = int(variant == 'same-operation')
    entries = [('types', READER+'::{closure}', 'Types.lean', 56+offset, 56+offset),
               ('functions', READER, 'Funs.lean', 18, 59+offset)]
    lean_reader = 'SandproofSourceOriginRust.' + READER.split('::', 1)[1].replace('::', '.')
    for group, symbol, file, begin, end in entries:
        entries_for_symbol = [row for row in mapping[group] if row['rust_name'] == symbol]
        if len(entries_for_symbol) != 1:
            raise ValueError('missing or duplicated historical identity mapping: ' + symbol)
        row = entries_for_symbol[0]
        if (row['source'] != dict(file=str(SOURCE), begin_line=begin, end_line=end)
                or row['lean_file'] != LIB+'/'+file or not row['is_local']
                or row['lean_name'] != lean_reader + ('.closure' if group == 'types' else '')
                or (group == 'functions' and row['is_opaque'])):
            raise ValueError('unexpected historical identity mapping: ' + symbol)
    if rust.splitlines()[55+offset][25:53] != b'|r| r.operation == operation':
        raise ValueError('the shifted closure must compare the complete recorded operation')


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
    reference = ROOT/'verification/aeneas/stage1-protocol/source-origin/correct'/LIB
    normal = {name: sources.checked(reference/name, checksum)
              for name, checksum in inventory['generated']['correct'].items()}
    files = {name: (generated/LIB/name).read_bytes() for name in normal}
    check_locations(json.loads((generated/'translation.json').read_bytes()), rust, variant)
    check_generated(variant, files, normal)
    hashes = {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}
    record.update(head=head, rust=expected[str(SOURCE)], ir=ir_digest, generated=hashes)
    return {f'{LIB}/{name}': data for name, data in files.items()}
