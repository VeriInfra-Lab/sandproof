"""One Rust mutation substitutes the local operation for the recovered Pause operation."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
SOURCE = Path('controller-service/src/controller/lifecycle_inbox/source_work/full/continuation.rs')
TESTS = SOURCE.parents[1]/'tests.rs'
ORIGINAL = (b'    Ok(Some(OriginalContinueWorkRequest::from_ended_source(\n'
            b'        core::capture::OriginalContinueIdentity {\n'
            b'            key,\n'
            b'            epoch: plan.epoch,\n'
            b'            generation: plan.generation,\n'
            b'            vm: saved.vm,')
LOCAL_KEY = ORIGINAL.replace(b'            key,\n',
    b'            key: core::OperationKey { operation: record.work.anchor.local.operation, ..key },\n')


def local_key(source):
    if source.count(ORIGINAL) != 1 or LOCAL_KEY in source:
        raise ValueError('expected one original operation key at the work request constructor')
    return source.replace(ORIGINAL, LOCAL_KEY)
