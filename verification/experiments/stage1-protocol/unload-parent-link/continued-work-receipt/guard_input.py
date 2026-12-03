"""Inputs shared by the same-journal End discriminator check."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
PARENT = HERE.parent/'continued-work-question'
FULL = Path('controller-service/src/controller/lifecycle_inbox/source_work/full.rs')
END = FULL.with_suffix('')/'end.rs'
TESTS = FULL.parent/'tests.rs'
ORIGINAL = (b'                CaptureRequestEndOutcome::NoRequest => {\n'
            b'                    core::capture::CaptureWorkEnd::NoRequest { seal }\n')
WRONG = ORIGINAL.replace(b'CaptureWorkEnd::NoRequest', b'CaptureWorkEnd::Returned')


def wrong_end(data):
    if data.count(ORIGINAL) != 1 or WRONG in data:
        raise ValueError('expected the unique NoRequest branch of the receipt reader')
    return data.replace(ORIGINAL, WRONG)


def probe():
    parent = (PARENT/'native.rs.in').read_bytes()
    accept = b'    let answer =\n'
    if parent.count(accept) != 1:
        raise ValueError('different retained-row fixture in the recovered-question reader')
    guard = (HERE/'guard.rs.in').read_bytes()
    point = b'    let append_invalid = || {'
    if guard.count(point) != 1:
        raise ValueError('different reopened outbox fixture')
    guard = guard.replace(point, (HERE/'question-cases.rs.in').read_bytes() + (HERE/'activation-rows.rs.in').read_bytes() + point)
    fragment = (HERE/'receipt-cases.rs.in').read_bytes() + (HERE/'process-cases.rs.in').read_bytes() + guard
    return parent.replace(accept, fragment + accept)

CALLER = FULL.with_suffix('')/'continuation.rs'


def observe_site(data):
    start = b'    Ok(Some(OriginalContinueWorkRequest::from_ended_source(\n'
    finish = b'        row.file_policy,\n    )))\n}'
    if data.count(start) != 1 or data.count(finish) != 1 or data.index(start) >= data.index(finish):
        raise ValueError('expected the unique recovered-work constructor call')
    return data.replace(start, b'    Ok(Some(super::proof_observe_work_question(OriginalContinueWorkRequest::from_ended_source(\n'
                        ).replace(finish, b'        row.file_policy,\n    ))))\n}')
