"""Two changes to the same recovered-work declaration in the native and formal runs."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
EARLY = 'validate-before-saved'
RECEIPT = 'receipt-only'
CASES = ('original', EARLY, RECEIPT, 'restored')
VALIDATE = b'    super::validate_record(record, world)?;\n'
SAVED = b'    let Some(saved) = plan\n'
COMPARE = b'if saved.end_receipt != end || Some(saved.vm) != record.work.anchor.native.current_vm {'
SHORT = b'if saved.end_receipt != end {'


def work_source(rust, case):
    start = rust.index(b'pub(in crate::controller) fn work(')
    end = rust.index(b'\nfn action_record', start)
    body = rust[start:end]
    if (body.count(VALIDATE) != 1 or body.count(SAVED) != 1 or body.index(SAVED) >= body.index(VALIDATE)
            or body.count(COMPARE) != 1 or SHORT in body):
        raise ValueError('different retained-plan validation or recovered-VM comparison in work')
    if case == EARLY:
        body = body.replace(VALIDATE, b'').replace(SAVED, VALIDATE + SAVED)
    elif case == RECEIPT:
        body = body.replace(COMPARE, SHORT)
    elif case not in ('original', 'restored'):
        raise ValueError('unknown work variant: ' + case)
    return rust[:start] + body + rust[end:]


def tests():
    inherited = (HERE.parent / 'continued-work-question/native.rs.in').read_bytes()
    marker = b'    let answer =\n'
    if inherited.count(marker) != 1:
        raise ValueError('expected the original selected row before the parent observation read')
    return inherited.replace(marker, (HERE / 'prefix.rs.in').read_bytes() + marker) + b'\n' + (HERE / 'vm.rs.in').read_bytes()
