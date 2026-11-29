"""Compose the admitted Unload parent, startup and source readers with native completion."""
import argparse
import os
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
PARENT = HERE.parent
sys.path.insert(0, str(PARENT/'native-completion'))
from physical import ROOT, STAGE, check, load, write_json

leaf = load('shared_completion_leaf', PARENT/'native-completion/check.py')
from prepare import apply_view, original_inputs, sha

ROOTS = {'correct': 'SharedCompletion', 'ignore-status': 'SharedWrongStatus'}
COMMON = ('NativeDiscriminants', 'StartupEffects', 'StartupRows', 'StartupPort', 'StartupProviders')


def check_provider_sources():
    providers = leaf.read(HERE/'provider-sources.json')
    for name, row in providers.items():
        original = leaf.git('show', row['provider'] + ':' + name)
        current = (ROOT/name).read_bytes()
        if sha(original) != row['original'] or sha(current) != row['current']:
            raise ValueError('unreviewed provider Rust source: ' + name)
        for function in row['functions']:
            pattern = rb'(?ms)^(?:pub(?:\([^\n)]*\))? )?fn ' + re.escape(function.encode()) + rb'\b.*?^\}\n'
            bodies = re.findall(pattern, original)
            if len(bodies) != 1 or re.findall(pattern, current) != bodies:
                raise ValueError('changed provider Rust function: ' + function)
    return providers


def parent_inputs(capture):
    originals, _ = original_inputs()
    current, rust = leaf.parent_files(capture)
    views = leaf.read(PARENT/'current-readiness-views.json')
    files = {}
    for name, expected in leaf.read(HERE/'parent-inputs.json').items():
        if name in current:
            data = current[name]
        else:
            data = originals[name]
            if name in views:
                data = apply_view(data, views[name])
        if sha(data) != expected:
            raise ValueError('changed parent, startup or source-reader input: ' + name)
        files[name] = data
    return files, rust


def connect_native(files, native):
    # Only the original Vec.is_empty primitive is used from this provider. The
    # complete parent imports the same declaration via its shared value bindings.
    pattern = rb'(?m)^def alloc\.vec\.Vec\.is_empty[^\n]*\n    Result Bool := [^\n]+$'
    original = re.findall(pattern, native['SandproofFoundations/FunsExternal.lean'])
    shared = re.findall(pattern, files['SandproofStage1Request/SharedValueBindings.lean'])
    if len(original) != 1 or shared != original:
        raise ValueError('the two registered Vec.is_empty declarations differ')
    isolation = load('shared_completion_isolation', STAGE/'unload-base-provenance/materialize.py')
    for name, data in native.items():
        if name in ('SandproofFoundations/FunsExternal.lean', 'SandproofFoundations/Types.lean'):
            continue
        if name == 'SandproofNativeReadiness/Types.lean':
            data = isolation.apply_isolation(data, leaf.read(HERE/'native-type-attributes.json'))
        if name == 'SandproofNativeReadiness/FunsExternal.lean':
            original_imports = b'import SandproofFoundations.FunsExternal\nimport SandproofNativeReadiness.Types\n'
            if not data.startswith(original_imports) or data.count(original_imports) != 1:
                raise ValueError('changed native external adapter imports')
            data = (b'import SandproofStage1Request.SharedValueBindings\nimport NativeDiscriminants\n'
                    + data[len(original_imports):])
        if name in files and data != files[name]:
            raise ValueError('incompatible parent and native input: ' + name)
        files[name] = data


def materialize(parent, native, ir, variant, output, packages, lean_mcp, aeneas):
    output.mkdir(mode=0o700)
    providers = check_provider_sources()
    files, rust = parent_inputs(parent)
    connect_native(files, leaf.native_files(native, ir, variant, output/'native-inputs', aeneas))
    for name in (*COMMON, ROOTS[variant]):
        files[name + '.lean'] = (HERE/(name + '.lean.in')).read_bytes()
    project = output/'project'
    expected = leaf.write_project(project, files, ROOTS[variant], 'unload-shared-completion', packages, lean_mcp)
    write_json(output/'inputs.json', dict(files=expected, parent_rust=rust, provider_sources=providers, variant=variant))
    return project, expected


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ('parent', 'native', 'output', 'packages', 'lean-mcp'):
        cli.add_argument('--'+name, required=True, type=Path)
    cli.add_argument('--variant', required=True, choices=ROOTS)
    cli.add_argument('--native-ir', type=Path)
    cli.add_argument('--aeneas', type=Path, default=ROOT/'.tools/aeneas/bin/aeneas')
    cli.add_argument('--prepare-only', action='store_true')
    args = cli.parse_args()
    output = args.output.resolve()
    project, expected = materialize(args.parent.resolve(strict=True), args.native.resolve(strict=True),
        args.native_ir or args.native/'source/artifacts/native-readiness.llbc', args.variant,
        output, args.packages, args.lean_mcp, args.aeneas)
    if not args.prepare_only:
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(args.packages.resolve(strict=True))
        check(project, args.variant, expected, output/'physical', root=ROOTS[args.variant])


if __name__ == '__main__':
    main()
