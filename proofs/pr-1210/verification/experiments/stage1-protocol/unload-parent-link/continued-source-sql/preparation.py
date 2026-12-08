"""The exact Rust source change at the singleton metadata guard."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
STAGE = HERE.parents[1]
ROOT = STAGE.parents[2]
SOURCE = Path('controller-service/src/controller/lifecycle_inbox/source_work/codec.rs')
TESTS = SOURCE.with_name('tests.rs')
ANCHOR = b'    let (len, reserve): (i64, i64) = connection.query_row('
GUARD = b'    if count != 1 {\n        return Err(JournalError::CorruptStore);\n    }\n'
VARIANTS = ('original', 'early-count-guard')


def selected(data, variant):
    if data.count(ANCHOR) != 1 or GUARD + ANCHOR in data or variant not in VARIANTS:
        raise ValueError('expected the original count followed by the numbers query')
    return data if variant == 'original' else data.replace(ANCHOR, GUARD + ANCHOR)


def restore(data, original):
    if selected(original, 'early-count-guard') != data:
        raise ValueError('restoration requires the actual early guard')
    return original
