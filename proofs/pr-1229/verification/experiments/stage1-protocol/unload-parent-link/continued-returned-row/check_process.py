"""Connect the real host process value to the request copied by the returned row."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess

from check_rows import (HERE, LIB, ROOT, capture, check_protocol, common_files, compare, declarations, leaf,
                        proof_files, read, shared_work)
from receipt_profile import ACTIVATION_METHODS, CORE, PROCESS, PROCESS_EQ
from question_clone import reuse
from row_view import receipt_functions, receipt_modules

SOURCE = HERE.parents[1] / 'source-observation'
AUDIT = 'SandboxModel.Stage1Protocol.SourceObservation.Equality'
ROOT_PAGE = 'ReturnedProcess'


def process_functions(signatures):
    calls = dict(signatures)
    symbol = 'alloc.string.String.Insts.CoreCloneClone.clone'
    if calls.pop(symbol) != ': String → Result String':
        raise ValueError('different String::clone signature')
    provider = ROOT / 'verification/aeneas/network/SandproofNetwork/FunsExternal.lean'
    decl, = re.findall(r'(?m)^def ' + re.escape(symbol) + r' \(value : String\) : Result String := \.ok value$',
                       provider.read_text())
    data = receipt_functions(calls)
    end = ('end ' + LIB + '\n').encode()
    if not data.endswith(end):
        raise ValueError('different receipt provider namespace')
    return data.removesuffix(end) + decl.encode() + b'\n' + end


def old_equality(generated):
    previous = ROOT / 'verification/aeneas/stage1-protocol/source-observation/correct/SandproofSourceObservation'
    for path in ('Funs.lean', 'Types.lean'):
        if path == 'Funs.lean':
            left, right = [declarations(d / path, PROCESS_EQ)[PROCESS_EQ] for d in (previous, generated)]
        else:
            pattern = r'(?m)^structure ' + re.escape(PROCESS) + r' where\n(?:^  \w+ : [^\n]+\n)+'
            (left,), (right,) = (re.findall(pattern, (d / path).read_text()) for d in (previous, generated))
        if left != right:
            raise ValueError('different original SourceProcessIdentity representation or equality')
    helper, = re.findall(r'(?ms)^theorem ok_and\b.*?(?=\n\ntheorem)', (SOURCE / 'Equality.lean.in').read_text())
    bridge = ((HERE / 'ProcessExports.lean.in').read_text() + 'namespace ' + AUDIT + '\n' + helper +
              '\nend ' + AUDIT + '\n')
    return {'SandboxModel/Lifecycle/Protocol/SourceObservation/Equality.lean': bridge.encode(),
            'SourceEquality.lean': (SOURCE / 'SourceEquality.lean.in').read_bytes()}


def check_activation(generated):
    previous = ROOT / 'verification/aeneas/stage1-protocol/unload-parent-link/SandproofOriginalSourceRows'
    before, now = [declarations(d / 'Funs.lean', CORE + '.') for d in (previous, generated)]
    for short in ACTIVATION_METHODS:
        if short.endswith('.activation_command'):
            continue  # This constructor is newly extracted on the historical continue identity.
        name = CORE + '.' + short
        if before[name] != now[name]:
            raise ValueError('different original command/accessor/comparison: ' + name)
    for name in ('ids.SandboxId', 'ids.VmId', 'model.Command', 'model.LogicalEffectId', 'model.EffectId'):
        pattern = r'(?ms)^(?:def|structure|inductive) ' + re.escape(CORE + '.' + name) + r'\b.*?(?=\n/--|\nend \w+\s*\Z)'
        (left,), (right,) = [re.findall(pattern, (d / 'Types.lean').read_text()) for d in (previous, generated)]
        if left.rstrip() != right.rstrip():
            raise ValueError('different original command type: ' + name)


def check(parent, tools, packages, mcp, output, *, activation=False, question=False):
    if subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT):
        raise ValueError('expected clean candidate')
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    opts = dict(ready=True, rows=True, receipt=True)
    activation = activation or question
    parent_opts = dict(opts, process=activation, activation=question)
    child_opts = dict(opts, process=True, activation=activation, question=question)
    base, _, _ = read(parent, 'original', tools, **parent_opts)
    if base['source'] != head:
        raise ValueError('validated receipt belongs to another revision')
    output.mkdir(mode=0o700)
    full = output / 'capture'
    capture(full, 'original', tools, **child_opts)
    current, _, _ = read(full, 'original', tools, **child_opts)
    if (current['source'], current['archive']) != (head, base['archive']):
        raise ValueError('different process and receipt source archives')
    shared_work(parent, full)
    generated = Path('generated') / LIB
    for prefix, count in (('ready_records', 11), ('scan_continued_rows', 3), ('continued_row', 3)):
        compare(parent / generated / 'Funs.lean', full / generated / 'Funs.lean', prefix, count)
    check_protocol(full)
    files = common_files() | receipt_modules(full, current['generated'], functions=process_functions)
    files.update(proof_files(receipt=True))
    files.update(old_equality(full / generated))
    files[ROOT_PAGE + '.lean'] = (HERE / (ROOT_PAGE + '.lean.in')).read_bytes()
    root = ROOT_PAGE
    case = 'returned-process'
    if activation:
        root = 'ReturnedActivation'
        case = 'returned-activation'
        check_activation(full / generated)
        files[root + '.lean'] = (HERE / (root + '.lean.in')).read_bytes()
    if question:
        root = 'ReturnedQuestion'
        case = 'returned-question'
        clone = 'capture.continuation.OriginalContinueWorkRequest.Insts.CoreCloneClone.clone'
        old, new = [declarations(folder / generated / 'Funs.lean', clone) for folder in (parent, full)]
        if set(old) != {clone} or old != new:
            raise ValueError('different final clone in the issued row')
        files['QuestionCloneReuse.lean'] = reuse(full / generated)
        foundation = 'SandboxModel/Foundations/Cloning.lean'
        files[foundation] = (ROOT / foundation).read_bytes()
        files[root + '.lean'] = (HERE / (root + '.lean.in')).read_bytes()
    project = output / 'project'
    expected = leaf.write_project(project, files, root, 'unload-returned-process', packages, mcp)
    os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
    physical = output / 'physical'
    actual = leaf.check(project, case, expected, physical, root=root)
    checked = json.loads((physical / 'checked.json').read_bytes())
    if read(parent, 'original', tools, **parent_opts)[0] != base or read(full, 'original', tools, **child_opts)[0] != current:
        raise ValueError('current receipt or process capture changed during checking')
    before, after = ('receipt_ir', 'process_ir')
    if activation:
        before, after = ('process_ir', 'activation_ir')
    if question:
        before, after = ('activation_ir', 'question_ir')
    links = {before: base['ir'], after: current['ir']}
    leaf.write_json(output / 'result.json', dict(complete=True, source=head, archive=current['archive'], **links, actual=actual,
                    commands=current['commands'] + checked['commands'], ning_acceptance=False))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('parent', 'tools', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--activation', action='store_true', help='expand the command filter on the checked process view')
    parser.add_argument('--question', action='store_true', help='expand the complete clone on the checked activation view')
    args = parser.parse_args()
    os.umask(0o077)
    check(*(p.resolve(strict=True) for p in (args.parent, args.tools, args.packages, args.lean_mcp)),
          args.output.resolve(), activation=args.activation, question=args.question)
