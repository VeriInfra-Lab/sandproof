"""Check original record selection with the admitted saved-question key and #773 reader."""
import argparse
import json
import os
from pathlib import Path
import sys

from preparation import HERE, ROOT, STAGE, VARIANTS
from projection import render_key
import capture
import provider

sys.path.insert(0, str(HERE.parent/'continued-history'))
sys.path.insert(0, str(HERE.parent/'native-completion'))
from physical import check, closure, load, write_json

history = load('record_history', HERE.parent/'continued-history/check.py')
ROOTS = {'original': 'HistoryRecordCorrect', 'skip-first': 'HistoryRecordWrong'}


def compose(key_project, key_generation, raw_caller, variant):
    key = provider.checked_project(key_project, closure, history.sources.checked)
    row = 'SandproofSourceRowSqlSelect/Types.lean'
    types = 'SandproofSourceRetentionProviders/Types.lean'
    extension = 'SandproofSourceRetentionProviders/FunsExternal.lean'
    for name, manifest in [(row, HERE.parent/'continued-source-sql/row-read-attributes.json'),
                           (types, HERE/'provider-type-attributes.json')]:
        key[name] = history.views.apply_isolation(key[name], json.loads(manifest.read_bytes()))
    anchor = b'import SandproofSourceRetentionProviders.Types\n'
    if key[extension].count(anchor) != 1:
        raise ValueError('expected the original provider Types import')
    key[extension] = key[extension].replace(anchor, b'import RecordProviderDiscriminants\n')
    origin = history.sources.origin_files()
    reader = history.sources.reader_files()
    rows = 'SandproofOriginalSourceRows/Types.lean'
    for view in (history.views.read_json('isolation.json')['SandproofOriginalSourceRows.Types'],
                 json.loads((HERE.parent/'continued-history/row-attributes.json').read_bytes())):
        reader[rows] = history.views.apply_isolation(reader[rows], view)
    name = capture.LIB+'/Funs.lean'
    reader[name] = capture.install_caller(reader[name], raw_caller)
    files = dict(key)
    for group in (origin, reader):
        for name, data in group.items():
            if files.setdefault(name, data) != data:
                raise ValueError('different shared input: ' + name)
    for name in ('PendingIdentity', 'PendingContinued'):
        files[name+'.lean'] = (HERE.parent/'continued-history'/(name+'.lean.in')).read_bytes()
    files.update({p.stem: p.read_bytes() for p in HERE.glob('*.lean.in')})
    name = 'RecordKeyActual.lean'
    files[name] = render_key(files[name], key_generation, key['SourceSavedQuestionView.lean'])
    result = history.select(files, ROOTS[variant])
    if variant == 'skip-first' and 'HistoryRecordCaller.lean' in result:
        raise ValueError('skip-first root imports the correct caller proof')
    return result


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--variant', required=True, choices=VARIANTS)
    for name in ('key-actual', 'key-project', 'output', 'tools', 'packages', 'lean-mcp'):
        cli.add_argument('--'+name, required=True, type=Path)
    cli.add_argument('--prepare-only', action='store_true')
    args = cli.parse_args()
    os.umask(0o077)
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    variant = args.variant
    record = dict(variant=variant, complete=False, ning_acceptance=False)
    try:
        generation, record['key_source'] = provider.admitted_key(args.key_actual.resolve(strict=True), output, load)
        caller = output/'caller'
        capture.capture(variant, caller, args.tools.resolve(strict=True))
        raw = capture.generated_caller(caller/'generated', variant, capture.profile())
        files = compose(args.key_project.resolve(strict=True), generation, raw, variant)
        root, project = ROOTS[variant], output/'project'
        packages = args.packages.resolve(strict=True)
        inputs = history.leaf.write_project(project, files, root, 'unload-record-selection', packages,
                                            args.lean_mcp.resolve(strict=True))
        write_json(output/'inputs.json', dict(root=root, files=inputs))
        if not args.prepare_only:
            os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
            check(project, variant, inputs, output/'physical', root=root)
            record['complete'] = True
    finally:
        write_json(output/'result.json', record)


if __name__ == '__main__':
    main()
