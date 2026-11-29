"""Check both original Rust views and assemble their exact common Lean project."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile

from physical import ROOT, ROOTS, STAGE, check, closure, load, sha, write_json

HERE = Path(__file__).resolve().parent
PARENT = HERE.parent
NATIVE = STAGE/'native-readiness'
NS = 'SandproofUnloadFirstObservation'
LEAF = 'SandproofNativeReadiness'
sys.path.insert(0, str(PARENT))
from check_revision_pair import checked_capture, generated_inventory, git, source_identity
from prepare import apply_view
from prepare_revision_transport import PIN, PARENT_PROOF, TOOLS


def read(path):
    return json.loads(path.read_bytes())


def parent_files(capture):
    record = read(capture/'result.json')
    identity = source_identity(record['head'], record['driver_head'])
    profile = STAGE/'unload-startup-source/capture-profile.json'
    environment = ROOT/'verification/foundations-environment.json'
    for path in (PARENT/'capture.py', PARENT/'revision_capture.py', profile, environment):
        if path.read_bytes() != git('show', record['driver_head'] + ':' + str(path.relative_to(ROOT))):
            raise ValueError('original parent capture controls differ: ' + path.name)
    cfg = dict(read(profile)['parent'], namespace=NS, subdir=NS)
    target = read(environment)['target']
    checked_capture(capture, identity, cfg, target, 'parent')
    raw = read(capture/'actual.llbc')['translated']
    sources = {}
    with tarfile.open(capture/'source.tar') as archive:
        for row in raw['files']:
            local = row['name'].get('Local')
            if local and not Path(local).is_absolute():
                path = (ROOT/local).resolve(strict=True)
                if not path.is_relative_to(ROOT) or not archive.getmember(local).isfile():
                    raise ValueError('invalid parent Rust input: ' + local)
                source = archive.extractfile(local).read()
                if path.read_bytes() != source or (row['contents'] is not None and row['contents'].encode() != source):
                    raise ValueError('parent Rust input changed: ' + local)
                sources[local] = sha(path)

    # Use the existing reversible binder/type views on the two raw generated files.
    inputs = PARENT/'revision-call/inputs.json'
    types = PARENT/'revision-transport/inputs.json'
    views = read(PARENT/'current-readiness-views.json')
    files = {}
    for stem, inventory, key in [('Funs', inputs, 'generated_funs'), ('Types', types, 'generated_types')]:
        name = f'{NS}/{stem}.lean'
        data = apply_view((capture/'generated'/name).read_bytes(), read(inventory)[key][NS])
        files[name] = apply_view(data, views[name]) if name in views else data
    for stem in ('TypesExternal', 'FunsExternal'):
        name = f'{NS}/{stem}.lean'
        data = (PARENT_PROOF/(name + '.in')).read_bytes()
        files[name] = apply_view(data, views[name]) if name in views else data
    for directory, stem in [(PARENT_PROOF, 'ParentProof'), (PARENT_PROOF, 'ParentSuccess'), (PARENT, 'ParentErrors')]:
        files[stem + '.lean'] = (directory/(stem + '.lean.in')).read_bytes()
    return files, sources


def check_native_inputs(capture, record, inventory, raw, selection):
    originals = raw['translated']['files']
    for name, current in inventory['production_inputs'].items():
        previous = record['inputs'][name]
        if previous == current:
            continue
        used = [row for row in originals if row and
                (row['name'].get('Local') == name or row['name'].get('Local', '').endswith('/' + name))]
        if name in ('controller-service/src/controller/lifecycle_inbox/readiness/snapshot.rs',
                    'controller-service/src/controller/lifecycle_inbox/readiness/tests.rs') and not used:
            allowed = inventory['current_candidate_input_review']['source_changes']
            if allowed.get(name) != dict(original=previous, current=current):
                raise ValueError('unreviewed change outside the leaf Rust closure: ' + name)
            continue
        if selection['approved_input_rebindings'].get(name) != dict(original=previous, current=current):
            raise ValueError('unreviewed native production change: ' + name)
        original = capture/'source'/name
        if name != 'controller-service/src/controller/admission.rs' or sha(original) != previous:
            raise ValueError('wrong original Lifetime provider')
        referenced = [row['lean_name'] for group in record['translation'].values() if isinstance(group, list)
                      for row in group if isinstance(row, dict) and
                      (row.get('source') or {}).get('file', '').removeprefix('/').endswith(name)]
        if len(used) != 1 or referenced != ['SandproofNativeReadinessRust.sandproof_controller_service.controller.admission.Lifetime']:
            raise ValueError('native capture consumes another admission symbol')
        pattern = rb'(?m)(?:^#\[.*\]\n)*^pub struct Lifetime \{[^}]*\n\}'
        old, new = (re.findall(pattern, path.read_bytes()) for path in (original, ROOT/name))
        if len(old) != 1 or old != new:
            raise ValueError('full original Lifetime declaration changed')


def native_files(capture, ir, variant, scratch, aeneas):
    prepare = load('completion_native_prepare', NATIVE/'prepare.py')
    admit = load('completion_native_admission', NATIVE/'admission.py')
    inv = prepare.inventory(ROOT)
    record = read(capture/'result.json')
    if (record['kind'] != 'native-readiness-formal-development' or record['variant'] != variant
            or record['prepared'] is not True or 'error' in record):
        raise ValueError('expected a successful original preparation for ' + variant)
    logs = {row['label']: row for row in record['commands']}
    for name in ('charon', 'aeneas', 'admission-regressions'):
        if logs[name]['exit_code'] != 0 or logs[name]['log_sha256'] != sha(capture/(name + '.log')):
            raise ValueError('changed original native checker log: ' + name)
    raw = read(ir)
    selection = read(STAGE/'fixed-originals.json')['jobs']['native-readiness-' + variant]
    check_native_inputs(capture, record, inv, raw, selection)
    generated = capture/'generated'
    if (record['raw_generated'] != generated_inventory(generated)
            or admit.admit_generated(generated, variant) != record['translation']
            or sha(ir) != record['original_ir']['sha256']
            or admit.admit_ir(raw) != record['original_ir']['admission']):
        raise ValueError('original method IR or generated output differs')
    # Independently replay the retained LLBC. A consistent-looking result.json cannot
    # pair a different Rust variant's IR with the frozen generated method.
    if sha(aeneas) != read(ROOT/'verification/foundations-environment.json')['aeneas']['binary_sha256']:
        raise ValueError('unexpected Aeneas executable')
    replay = scratch.parent/'retranslated'
    replay.mkdir()
    with (scratch.parent/'retranslation.log').open('xb') as log:
        subprocess.run([str(aeneas), '-backend', 'lean', '-abort-on-error', '-warnings-as-errors',
                        '-split-files', '-emit-json', '-namespace', 'SandproofNativeReadinessRust',
                        '-subdir', LEAF, '-dest', str(replay), str(ir.resolve(strict=True))],
                       stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, check=True)
    if generated_inventory(replay) != record['raw_generated']:
        raise ValueError('retranslated original IR differs from the captured generated files')
    # Recreate the exact native-readiness preparation including the real Rust edit.
    paths = set(inv['production_inputs']) | set(inv['auxiliary_inputs']) | set(inv['dependency_inputs'])
    paths.update(row['path'] for row in inv['providers'].values())
    paths.add(str((NATIVE/'inventory.json').relative_to(ROOT)))
    for name in paths:
        dest = scratch/name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT/name, dest)
    _, preparation = prepare.prepare(scratch, variant)
    if (preparation != record['preparation'] or (scratch/prepare.SOURCE).read_bytes()
            != (capture/'source'/prepare.SOURCE).read_bytes()):
        raise ValueError('captured leaf Rust differs from the original variant')
    fixed = selection['views'][variant]
    if record['prepared_files'] != fixed['files']:
        raise ValueError('leaf closure differs from the reviewed original')
    files = {}
    for name, digest in fixed['files'].items():
        path = Path(name)
        short = path.name
        if path.parent.name == LEAF:
            source = NATIVE/'FunsExternal.lean.in' if short == 'FunsExternal.lean' else generated/LEAF/short
            dest = f'{LEAF}/{short}'
        elif path.parent.name == 'SandproofFoundations':
            source, dest = ROOT/path, f'SandproofFoundations/{short}'
        elif short.startswith('NativeCompletion'):
            source, dest = NATIVE/(short + '.in'), name
        else:
            source, dest = ROOT/path, name
        if sha(source) != digest or sha(capture/'source'/path) != digest:
            raise ValueError('changed leaf proof or generated body: ' + name)
        files[dest] = source.read_bytes()
    return files


def write_project(project, files, root, package, packages, lean_mcp):
    expected = {name: hashlib.sha256(data).hexdigest() for name, data in files.items()}
    project.mkdir()
    for name, data in files.items():
        dest = project/name
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)
    heads = sorted({name.split('/')[0].removesuffix('.lean') for name in files})
    lake = (f'name = "{package}"\n\n[[require]]\nname = "aeneas"\n'
            'git = { url = "https://github.com/AeneasVerif/aeneas", subDir = "backends/lean" }\n'
            f'rev = "{PIN}"\n')
    (project/'lakefile.toml').write_text(lake + ''.join(f'\n[[lean_lib]]\nname = "{h}"\n' for h in heads))
    for name in TOOLS:
        (project/name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT/name, project/name)
    (project/'artifacts').mkdir()
    (project/'.tools').mkdir()
    (project/'.tools/lean-mcp').symlink_to(lean_mcp.resolve(strict=True))
    (project/'.lake').mkdir()
    (project/'.lake/packages').symlink_to(packages.resolve(strict=True))
    if closure(project, [root+'.lean'], active_view='lakefile.toml') != expected:
        raise ValueError('unexpected composed import closure')
    return expected


def materialize(parent, native, ir, variant, output, packages, lean_mcp, aeneas):
    output.mkdir(mode=0o700)
    files, parent_sources = parent_files(parent)
    files.update(native_files(native, ir, variant, output/'native-inputs', aeneas))
    for stem in ('CompletionBinding', ROOTS[variant]):
        files[stem + '.lean'] = (HERE/(stem + '.lean.in')).read_bytes()
    project = output/'project'
    expected = write_project(project, files, ROOTS[variant], 'unload-native-completion', packages, lean_mcp)
    write_json(output/'inputs.json', dict(files=expected, parent_rust=parent_sources, variant=variant))
    return project, expected


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for opt in ('parent', 'native', 'output', 'packages', 'lean-mcp'):
        cli.add_argument('--'+opt, type=Path, required=True)
    cli.add_argument('--variant', choices=ROOTS, required=True)
    cli.add_argument('--aeneas', type=Path, default=ROOT/'.tools/aeneas/bin/aeneas')
    cli.add_argument('--native-ir', type=Path, help='retained original if relocated out of the native capture')
    cli.add_argument('--prepare-only', action='store_true')
    args = cli.parse_args()
    output = args.output.resolve()
    project, expected = materialize(args.parent.resolve(strict=True), args.native.resolve(strict=True),
        args.native_ir or args.native/'source/artifacts/native-readiness.llbc', args.variant, output,
        args.packages, args.lean_mcp, args.aeneas)
    if not args.prepare_only:
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(args.packages.resolve(strict=True))
        check(project, args.variant, expected, output/'physical')


if __name__ == '__main__':
    main()
