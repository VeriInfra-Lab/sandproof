"""Select the validation call and its error-mapping-only Rust mutation."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
FULL = Path('controller-service/src/controller/lifecycle_inbox/source_work/full.rs')
VALIDATOR = FULL.with_suffix('') / 'validate.rs'
PARENT = FULL.with_suffix('') / 'continuation.rs'
REQUEST_ACCESSOR = FULL.parent.with_suffix('.rs')
CONSTRUCTOR = Path('controller-service/src/capture/continuation.rs')
PRODUCTION_INPUTS = (PARENT, VALIDATOR, FULL, REQUEST_ACCESSOR, CONSTRUCTOR)
WRONG = 'propagate-binding-error'
CASES = ('original', WRONG, 'restored')
CALL = b'    full_binding(record, &capture.full).map_err(|_| JournalError::CorruptStore)?;'
DIRECT = b'    full_binding(record, &capture.full)?;'


def variant_source(original, variant):
    if variant not in CASES or original.count(CALL) != 1 or DIRECT in original:
        raise ValueError('expected the one error conversion in the recovered row validator')
    if variant == WRONG:
        return original.replace(CALL, DIRECT)
    return original


def reader():
    original = (HERE.parent / 'continued-work-question/native.rs.in').read_bytes()
    selected = b'    let row = &selected.records[0];\n'
    if original.count(selected) != 1:
        raise ValueError('missing original selected row')
    return original.replace(selected, selected + b'    row.proof_recovered_row_binding_error(&world);\n')
