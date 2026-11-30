"""The one checked source change shared by the Rust probe and Charon."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
STAGE = HERE.parents[1]
ROOT = STAGE.parents[2]
SOURCE = Path('controller-service/src/controller/lifecycle_inbox/source_work/full/continuation.rs')
TESTS = SOURCE.parents[1] / 'tests.rs'
ANCHOR = b'        || operation.kind != core::OperationKind::Pause\n'
RESTRICTED = ANCHOR + b'        || operation.id != local.operation\n'


def selected(original, variant):
    if original.count(ANCHOR) != 1 or RESTRICTED in original:
        raise ValueError('expected one unchanged failed-Pause guard')
    if variant == 'correct':
        return original
    if variant == 'same-operation':
        return original.replace(ANCHOR, RESTRICTED)
    raise ValueError('unknown history variant: ' + variant)


def restore(restricted, original):
    if restricted != selected(original, 'same-operation'):
        raise ValueError('restoration requires the actual changed source')
    return restricted.replace(RESTRICTED, ANCHOR)
