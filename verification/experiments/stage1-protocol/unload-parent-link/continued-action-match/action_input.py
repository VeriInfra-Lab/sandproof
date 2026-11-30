"""Bind the selected SQLite record and the attempt-only change in full::matches_action."""
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE = Path('controller-service/src/controller/lifecycle_inbox/source_work/full.rs')
WRONG = 'ignore-current-attempt'
CASES = ('original', WRONG, 'restored')
OWNER = b'logical.origin == core::EffectOrigin::Operation(key)'
ATTEMPT = b'\n                    && logical.current_attempt == action.command.attempt'


def action_source(source, case):
    if case not in CASES:
        raise ValueError('unknown matches_action case: ' + case)
    start = source.index(b'\nfn matches_action(')
    end = source.index(b'\nfn save(', start)
    body = source[start:end]
    if body.count(OWNER + ATTEMPT) != 1:
        raise ValueError('expected the current attempt comparison on the selected logical effect')
    if case == WRONG:
        return source[:start] + body.replace(OWNER + ATTEMPT, OWNER) + source[end:]
    return source


def tests():
    source = (HERE.parent / 'continued-work-question/native.rs.in').read_bytes()
    row = b'    let row = &selected.records[0];\n'
    if source.count(row) != 1:
        raise ValueError('expected one selected SQLite row in the recovered question test')
    return source.replace(row, row + b'    full::proof_check_selected_action_attempt(row, &world);\n')
