"""Check the identifier projection across one original and one candidate Lean closure."""
import argparse
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[5]))
from tools.proof_batch import closure


SQL = {
    'SandproofSourceRowSqlSelect/Funs.lean': {'Tuple': 2, 'ArrayT1': 2, 'ArrayT4': 2},
    'SourceRowSelectInputs.lean': {'Tuple': 2, 'ArrayT1': 2},
    'ComposedEffects.lean': {'ArrayT4': 2},
}
READER = {
    'SandproofUnloadContinuedReady/FunsExternal.lean': {'ArrayT1': 1},
    'SandproofUnloadContinuedReady/Funs.lean': {'ArrayT1': 1},
}
ROOTS = {
    'ContinuedDriverCaller': (21, READER),
    'SourceRowSqlComposition': (22, SQL),
    'SourceRowSqlCompositionWrong': (22, SQL),
    'ValidatedQuestion': (336, SQL | READER),
    'ValidatedQuestionWrong': (338, SQL | READER),
}


def compare(root, original, candidate):
    size, sites = ROOTS[root]
    before, after = (closure(path, [root + '.lean'], active_view='lakefile.toml')
                     for path in (original, candidate))
    if len(before) != size or before.keys() != after.keys():
        raise ValueError(f'{root}: local import closure changed')
    if {name for name in before if before[name] != after[name]} != sites.keys():
        raise ValueError(f'{root}: unexpected set of changed files')
    for name, receivers in sites.items():
        source = (original / name).read_bytes()
        restored = (candidate / name).read_bytes()
        for receiver, count in receivers.items():
            path = receiver.encode() + b'.Insts.RusqliteParamsParams.'
            old, new = path + b'__bind_in', path + b'bindIn'
            if (source.count(old) != count or new in source
                    or restored.count(new) != count or old in restored):
                raise ValueError(f'{name}: unexpected identifier count or collision for {receiver}')
            restored = restored.replace(new, old)
        if restored != source:
            raise ValueError(f'{name}: reversing the identifiers did not recover the original bytes')
    return len(before), len(sites)


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('root', choices=ROOTS)
    cli.add_argument('original', type=Path)
    cli.add_argument('candidate', type=Path)
    args = cli.parse_args()
    total, changed = compare(args.root, args.original.resolve(), args.candidate.resolve())
    print(f'{args.root}: {total} files, {changed} changed, original bytes recovered')
