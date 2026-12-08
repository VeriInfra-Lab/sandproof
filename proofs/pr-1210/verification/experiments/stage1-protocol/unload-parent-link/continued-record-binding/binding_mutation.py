"""The Rust mutation preserves sandbox and owner while replacing the retained operation."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
SOURCE = Path('controller-service/src/controller/lifecycle_inbox/source_work/full/continuation.rs')
TESTS = SOURCE.parents[1]/'tests.rs'
ORIGINAL = b'    if record.work.anchor.local != local {'
IGNORE_OPERATION = b'    if (crate::InternalLocalBinding { operation: local.operation, ..record.work.anchor.local }) != local {'


def ignore_operation(source):
    if source.count(ORIGINAL) != 1 or IGNORE_OPERATION in source:
        raise ValueError('expected a unique full local binding comparison in the original caller')
    return source.replace(ORIGINAL, IGNORE_OPERATION)
