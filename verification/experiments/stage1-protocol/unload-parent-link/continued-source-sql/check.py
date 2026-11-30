"""Compose the checked #1161 history and the fixed #984 source-load view at ready_records."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

from preparation import HERE, ROOT, SOURCE, STAGE, VARIANTS, selected

sys.path.insert(0, str(STAGE))
sys.path.insert(0, str(HERE.parent/'continued-history'))
sys.path.insert(0, str(HERE.parent/'native-completion'))
from physical import check, closure, load, sha, write_json
from unload_audit_driver import command

history = load('sql_history_parent', HERE.parent/'continued-history/check.py')
ROOTS = {'original': 'HistorySqlParent', 'early-count-guard': 'HistorySqlWrong'}
PROVIDER = 'c887260527b5071fd78a68f3f8d84698fd0c9bd2'
PROFILE = json.loads((HERE/'provider-inputs.json').read_bytes())


def checked_files(project, profile):
    files = closure(project, [profile['root'] + '.lean'], active_view='lakefile.toml')
    encoded = json.dumps(files, sort_keys=True, separators=(',', ':')).encode()
    if len(files) != profile['files'] or hashlib.sha256(encoded).hexdigest() != profile['inventory']:
        raise ValueError('different upstream physical inputs for ' + profile['root'])
    return {name: history.sources.checked(project/name, checksum) for name, checksum in files.items()}


def check_history(project):
    files = checked_files(project, PROFILE['history'])
    inv = history.sources.frozen(history.sources.ORIGIN/'inventory.json', history.sources.ORIGIN_INVENTORY)
    for name, checksum in inv['inputs'].items():
        history.sources.checked(ROOT/name, checksum)
    reader = history.sources.reader_files()
    history.sources.check_reader(reader['SandproofUnloadContinuedReady/Funs.lean'],
                                 files['SandproofUnloadContinuedReady/Funs.lean'])
    return files


def replay_codec(actual, output, executable, record):
    fixed = json.loads((ROOT/'verification/foundations-environment.json').read_bytes())
    if sha(executable) != fixed['aeneas']['binary_sha256']:
        raise ValueError('expected the fixed Aeneas executable')
    generated = output/'retranslated'
    generated.mkdir()
    ir = actual/'actual.llbc'
    before = sha(ir)
    name = 'SandproofSourceLoadErrors'
    command(record, os.environ, ROOT, output, 'replay', [executable, '-backend', 'lean', '-abort-on-error',
            '-warnings-as-errors', '-split-files', '-emit-json', '-namespace', name, '-subdir', name,
            '-dest', generated, ir])
    def inventory(folder):
        return {str(p.relative_to(folder)): sha(p) for p in folder.rglob('*') if p.is_file()}
    if before != sha(ir) or inventory(generated) != inventory(actual/'generated'):
        raise ValueError('fixed Aeneas replay differs from the selected codec capture')


def check_rust(actual, variant):
    """The inherited codec stages wrappers; compare unstaged production separately."""
    raw = json.loads((actual/'actual.llbc').read_bytes())['translated']
    names = {f['name']['Local']: f['contents'] for f in raw['files'] if f and
             'Local' in f['name'] and not Path(f['name']['Local']).is_absolute()}
    if sorted(names) != PROFILE['rust']:
        raise ValueError('different local Rust input closure in codec LLBC')
    with tarfile.open(actual/'source.tar') as source:
        for name, embedded in names.items():
            archived = source.extractfile(name).read()
            if archived != (ROOT/name).read_bytes():
                raise ValueError('production source differs from the codec provider: ' + name)
            staged = (actual/'source'/name).read_bytes()
            if embedded is not None and staged != embedded.encode():
                raise ValueError('LLBC source differs from the staged source: ' + name)
    return hashlib.sha256(selected((ROOT/SOURCE).read_bytes(), variant)).hexdigest()


def codec_project(actual, prior, audit, output, packages, mcp, variant):
    # Run the provider's existing raw IR, staged-wrapper and generated-body admission
    # from Git-tracked bytes. The same public commit works for either variant.
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        clean = Path(tmp)
        archive = clean/'provider.tar'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, PROVIDER, 'verification', 'tools',
                        'scripts', 'lean-toolchain', 'lake-manifest.json'], cwd=ROOT, check=True)
        with tarfile.open(archive) as source:
            source.extractall(clean, filter='data')
        entry = clean/HERE.parent.relative_to(ROOT)/'source-load-errors/prepare.py'
        subprocess.run([sys.executable, entry, '--actual', actual, '--prior', prior, '--audit', audit,
                        '--output', output/'codec', '--lake-packages', packages, '--lean-mcp', mcp], check=True)
    plan = json.loads((output/'codec/plan.json').read_bytes())
    if plan['variant'] != variant:
        raise ValueError('wrong fixed codec variant')
    return checked_files(output/'codec', PROFILE['codec'][variant])


def composition(variant, historical, codec):
    row_types = 'SandproofSourceRowSqlSelect/Types.lean'
    isolation = json.loads((HERE/'row-read-attributes.json').read_bytes())
    files = dict(historical)
    for name, data in codec.items():
        data = history.views.apply_isolation(data, isolation) if name == row_types else data
        if files.setdefault(name, data) != data:
            raise ValueError('different bytes at a shared provider module: ' + name)
    files.update({path.stem: path.read_bytes() for path in HERE.glob('*.lean.in')})
    inputs = history.select(files, ROOTS[variant])
    if variant == 'early-count-guard' and ('SourceLoadErrors.lean' in inputs or 'HistorySqlPrefix.lean' in inputs):
        raise ValueError('negative root imported the normal source-load theorem')
    return inputs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--variant', choices=VARIANTS, required=True)
    for name in ('history', 'actual', 'config', 'config-audit', 'output', 'packages', 'lean-mcp', 'aeneas'):
        parser.add_argument('--' + name, required=True, type=Path)
    parser.add_argument('--prepare-only', action='store_true')
    args = parser.parse_args()
    os.umask(0o077)
    output = args.output.resolve()
    packages, mcp = args.packages.resolve(strict=True), args.lean_mcp.resolve(strict=True)
    output.mkdir(mode=0o700)
    record = dict(variant=args.variant, complete=False, commands=[])
    try:
        historical = check_history(args.history)
        codec = codec_project(args.actual.resolve(strict=True), args.config.resolve(strict=True),
                             args.config_audit.resolve(strict=True), output, packages, mcp, args.variant)
        replay_codec(args.actual.resolve(strict=True), output, args.aeneas.resolve(strict=True), record)
        record['production_codec'] = check_rust(args.actual, args.variant)
        root = ROOTS[args.variant]
        files = composition(args.variant, historical, codec)
        project = output/'project'
        inputs = history.leaf.write_project(project, files, root, 'unload-continued-source-sql', packages, mcp)
        write_json(output/'inputs.json', dict(root=root, files=inputs, retained_rust=PROFILE['rust']))
        if not args.prepare_only:
            os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
            check(project, args.variant, inputs, output/'physical', root=root)
            record['complete'] = True
    finally:
        write_json(output/'result.json', record)


if __name__ == '__main__':
    main()
