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

CTOR_SOURCE = Path('controller-service/src/capture/continuation.rs')
RECEIPT_FIELD = b'            source,\n            end_receipt,\n            network_policy,'
SWAPPED = RECEIPT_FIELD.replace(b'            end_receipt,', b'''            end_receipt: CaptureWorkEndReceipt {
                work_binding: end_receipt.end_binding,
                end_binding: end_receipt.work_binding,
                ..end_receipt
            },''')


def swap_receipt(source):
    if source.count(RECEIPT_FIELD) != 1 or SWAPPED in source:
        raise ValueError('expected a unique original receipt at the work constructor')
    return source.replace(RECEIPT_FIELD, SWAPPED)
