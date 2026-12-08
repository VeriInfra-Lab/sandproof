"""The single Rust edit used to test whether the continued reader visits slot zero."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
STAGE = HERE.parents[1]
ROOT = STAGE.parents[2]
SOURCE = Path('controller-service/src/controller/lifecycle_inbox/source_work/full/continuation.rs')
TESTS = SOURCE.parents[1]/'tests.rs'
BEFORE = b'    let mut record_index = 0;\n'
AFTER = b'    let mut record_index = 1;\n'
VARIANTS = ('original', 'skip-first')


def selected(original, variant):
    if original.count(BEFORE) != 1 or AFTER in original or variant not in VARIANTS:
        raise ValueError('expected the original slot-zero scan')
    return original if variant == 'original' else original.replace(BEFORE, AFTER)


def restore(data, original):
    if selected(original, 'skip-first') != data:
        raise ValueError('restoration requires the actual skip-first mutation')
    return original
