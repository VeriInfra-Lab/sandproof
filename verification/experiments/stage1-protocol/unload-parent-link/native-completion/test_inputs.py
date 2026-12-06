"""Reject cross-paired LLBC even after updating the local preparation record."""
import argparse
import json
from pathlib import Path
import shutil
import tempfile

from check import native_files, read


def reject_splice(capture, other, other_ir, variant, aeneas):
    with tempfile.TemporaryDirectory() as directory:
        base = Path(directory)
        mixed = base/'mixed'
        mixed.mkdir()
        shutil.copytree(capture/'generated', mixed/'generated')
        for name in ('aeneas.log', 'charon.log', 'admission-regressions.log'):
            shutil.copyfile(capture/name, mixed/name)
        (mixed/'source').symlink_to((capture/'source').resolve(strict=True))
        record = read(capture/'result.json')
        record['original_ir'] = read(other/'result.json')['original_ir']
        (mixed/'result.json').write_text(json.dumps(record))
        try:
            native_files(mixed, other_ir, variant, base/'native-inputs', aeneas)
        except ValueError as error:
            if str(error) != 'retranslated original IR differs from the captured generated files':
                raise
        else:
            raise AssertionError('other variant LLBC accepted: ' + variant)


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ('correct', 'wrong', 'aeneas'):
        cli.add_argument('--'+name, type=Path, required=True)
    for name in ('correct-ir', 'wrong-ir'):
        cli.add_argument('--'+name, type=Path)
    args = cli.parse_args()
    reject_splice(args.correct, args.wrong, args.wrong_ir or args.wrong/'source/artifacts/native-readiness.llbc',
                  'correct', args.aeneas)
    reject_splice(args.wrong, args.correct, args.correct_ir or args.correct/'source/artifacts/native-readiness.llbc',
                  'ignore-status', args.aeneas)
    print('Rejected both crossed original LLBC / generated-method pairs after retranslating.')
