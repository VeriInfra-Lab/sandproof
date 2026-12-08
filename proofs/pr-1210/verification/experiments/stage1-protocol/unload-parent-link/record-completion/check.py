"""Check the World record returned by the original Unload native and base readers."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import sys
import tarfile

HERE = Path(__file__).resolve().parent
PARENT = HERE.parent
sys.path.insert(0, str(PARENT / 'native-completion'))
from physical import ROOT, STAGE, check, closure, load, write_json

shared = load('record_shared_completion', PARENT/'shared-completion/check.py')
from check_revision_pair import check_pair, git, source_identity
from prepare import materialize_current
from prepare_revision_call import prepare_call

ROOTS = {'correct': 'RecordCorrect', 'ignore-status': 'RecordWrong'}
COMMON = ('RecordCarriers', 'RecordRead', 'RecordWitness', 'RecordParent', 'RecordFailure')
NATIVE = 'SandproofUnloadNativeSnapshot'
PRODUCER = '9ce0d22bb69d2dcae9d0033a1beb873051a2a7ae'
SOURCE = 'controller-service/src/controller/lifecycle_inbox/readiness/snapshot.rs'


def producer_view(name, original):
    namespace = b'namespace SandproofUnloadNativeSnapshot\n'
    binders = b'\nvariable [Representations]' + (b' [Calls]' if name == 'Funs' else b'') + b'\n'
    if original.count(namespace) != 1:
        raise ValueError('changed producer namespace')
    data = original.replace(namespace, namespace + binders)
    if name == 'Funs':
        instance = b'impl_def sandbox_controller_core.ids.TenantId.Insts.CoreCmpPartialEqTenantId'
        if data.count(instance + b' :') != 1:
            raise ValueError('changed producer instance')
        return data.replace(instance + b' :', instance + b' [Representations] [Calls] :')
    if name != 'Types' or data.count(b'@[discriminant isize, rust_type') != 3 or data.count(b'@[discriminant isize]\n') != 1:
        raise ValueError('changed producer type attributes')
    return data.replace(b'@[discriminant isize, rust_type', b'@[rust_type').replace(b'@[discriminant isize]\n', b'')


def check_producer(project):
    raw = STAGE/'unload-base-provenance/extraction/native'/NATIVE
    for name in ('Funs', 'Types'):
        path = raw/(name + '.lean')
        captured = git('show', PRODUCER + ':' + str(path.relative_to(ROOT)))
        if captured != path.read_bytes() or producer_view(name, captured) != (project/NATIVE/path.name).read_bytes():
            raise ValueError('changed original native snapshot view: ' + name)
    current = (ROOT/SOURCE).read_bytes()
    reviewed = shared.leaf.read(PARENT/'shared-completion/provider-sources.json')[SOURCE]['current']
    if hashlib.sha256(current).hexdigest() != reviewed:
        raise ValueError('unreviewed producer Rust file')
    pattern = rb'(?ms)^pub\(in crate::controller\) fn native_snapshot\b.*?^\}\n'
    bodies = re.findall(pattern, git('show', PRODUCER + ':' + SOURCE))
    if len(bodies) != 1 or re.findall(pattern, current) != bodies:
        raise ValueError('changed native_snapshot producer')


def base_sources(capture):
    sources = {}
    raw = shared.leaf.read(capture/'actual.llbc')['translated']
    with tarfile.open(capture/'source.tar') as archive:
        for row in raw['files']:
            name = row['name'].get('Local')
            if not name or Path(name).is_absolute():
                continue
            path = (ROOT/name).resolve(strict=True)
            if not path.is_relative_to(ROOT) or not archive.getmember(name).isfile():
                raise ValueError('invalid original base Rust input: ' + name)
            data = archive.extractfile(name).read()
            if data != path.read_bytes() or (row['contents'] is not None and row['contents'].encode() != data):
                raise ValueError('changed original base Rust input: ' + name)
            sources[name] = hashlib.sha256(data).hexdigest()
    return sources


def merge_inputs(files, project, inputs):
    for name, digest in inputs.items():
        data = (project/name).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest or (name in files and files[name] != data):
            raise ValueError('incompatible record and completion input: ' + name)
        files[name] = data


def materialize(base, parent, native, ir, variant, output, packages, mcp, aeneas):
    output.mkdir(mode=0o700)
    prepared, shared_inputs = shared.materialize(parent, native, ir, variant, output/'completion', packages, mcp, aeneas)
    record = shared.leaf.read(parent/'result.json')
    identity = source_identity(record['head'], record['driver_head'])
    # shared.materialize admitted these controls against the capture driver's Git object.
    config = shared.leaf.read(STAGE/'unload-startup-source/capture-profile.json')['parent']
    target = shared.leaf.read(ROOT/'verification/foundations-environment.json')['target']
    cfg = dict(config, namespace=shared.leaf.NS, subdir=shared.leaf.NS)
    pair = check_pair(base, parent, identity, cfg, target)
    sources = base_sources(base)
    revision, original = output/'revision', output/'parent-link'
    prepare_call(base/'generated/SandproofUnloadBaseSnapshot', parent/'generated'/shared.leaf.NS,
                 packages, mcp, revision, identity=identity)
    materialize_current(original, revision, identity)
    check_producer(original)
    files = {}
    merge_inputs(files, original, closure(original, ['BaseWorldParent.lean'], active_view='lakefile.toml'))
    merge_inputs(files, prepared, shared_inputs)
    for name in (*COMMON, ROOTS[variant]):
        files[name + '.lean'] = (HERE/(name + '.lean.in')).read_bytes()
    project = output/'project'
    expected = shared.leaf.write_project(project, files, ROOTS[variant], 'unload-record-completion', packages, mcp)
    write_json(output/'inputs.json', dict(files=expected, base_rust=sources, variant=variant, pair=pair, producer=PRODUCER))
    return project, expected


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ('base', 'parent', 'native', 'output', 'packages', 'lean-mcp'):
        cli.add_argument('--' + name, required=True, type=Path)
    cli.add_argument('--variant', choices=ROOTS, required=True)
    cli.add_argument('--native-ir', type=Path)
    cli.add_argument('--aeneas', type=Path, default=ROOT/'.tools/aeneas/bin/aeneas')
    cli.add_argument('--prepare-only', action='store_true')
    args = cli.parse_args()
    output = args.output.resolve()
    project, inputs = materialize(args.base.resolve(strict=True), args.parent.resolve(strict=True),
        args.native.resolve(strict=True), args.native_ir or args.native/'source/artifacts/native-readiness.llbc',
        args.variant, output, args.packages.resolve(strict=True), args.lean_mcp.resolve(strict=True), args.aeneas)
    if not args.prepare_only:
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(args.packages.resolve(strict=True))
        check(project, args.variant, inputs, output/'physical', root=ROOTS[args.variant])


if __name__ == '__main__':
    main()
