"""Add only the raw outer method and its three raw carriers to the admitted Ready view."""
import json
from pathlib import Path
import re

from capture_outer import HERE, MODULE, digest
from tools.acceptance_receipts import write_json
from tools.proof_batch import closure

ORDER = 'ReadyTransactionOrder'
AUDITS = ('transaction_order', 'success_iff', 'successful_fill_input', 'negative_clock', 'world_first_error',
          'final_identity_error', 'commit_error', 'base_first_error', 'fill_first_error')


def chunks(directory, name, pins):
    page = directory / name
    if digest(page) != pins[name]:
        raise ValueError('original generated page differs: ' + str(page))
    return re.split(r'(?=^/--|^end Sandproof)', page.read_text(), flags=re.M)


def additions(full, base, namespace):
    # Only imports and module delimiters may change namespace in the common declarations.
    def shared(chunk):
        return re.sub(r'^(import |namespace |end )' + MODULE + r'\b', r'\g<1>' + namespace, chunk, flags=re.M)
    common = iter(base)
    expected = next(common, None)
    added = []
    for chunk in full:
        if shared(chunk) == expected:
            expected = next(common, None)
        else:
            added.append(chunk)
    if expected is not None:
        raise ValueError('original base declarations changed or were reordered')
    return added


def generated_page(base, parent, outer):
    pins = json.loads((HERE / 'generated-inputs.json').read_bytes())
    types, funcs = (additions(chunks(outer, name, pins['outer']), chunks(base, name, pins['base']), base.name)
                    for name in ('Types.lean', 'Funs.lean'))
    parent_types = chunks(parent, 'Types.lean', pins['parent'])
    if len(types) != 10 or any(t not in parent_types for t in types[:7]):
        raise ValueError('the seven generated host/Serde traits must agree with the actual parent')
    names = ['sandproof_controller_service::' + n for n in (
        'journal::Journal', 'controller::transaction::CommittedWorld', 'controller::ControllerJournal')]
    if [t.splitlines()[0] for t in types[7:]] != ['/-- [' + name + ']' for name in names]:
        raise ValueError('expected exactly the journal, committed world and controller carriers')
    body, = funcs
    if '::lifecycle_ready_candidate]:' not in body.splitlines()[0]:
        raise ValueError('missing original outer method')
    return ((HERE / 'Carriers.lean.in').read_text() + '\n' + ''.join(types[7:])
            + (HERE / 'Calls.lean.in').read_text() + '\n' + body + 'end ' + MODULE + '\n')


def extend(project, base, parent, outer):
    prior = json.loads((project / 'plan.json').read_bytes())
    if prior['root'] != 'ReadyReturnedSnapshot' or prior['files'] != closure(
            project, [prior['root'] + '.lean'], active_view='lakefile.toml'):
        raise ValueError('expected the unchanged admitted base reader proof')
    with (project / 'ReadyTransaction.lean').open('x') as stream:
        stream.write(generated_page(base, parent, outer))
    proof = (HERE / (ORDER + '.lean.in')).read_text()
    if re.findall(r'^#audit_controller_proof (\S+)$', proof, re.M) != [
            'SandboxModel.Stage1Protocol.ReadyTransactionOrder.' + n for n in AUDITS]:
        raise ValueError('outer proof declarations differ')
    with (project / (ORDER + '.lean')).open('x') as stream:
        stream.write(proof)
    with (project / 'lakefile.toml').open('a') as lake:
        for module in ('ReadyTransaction', ORDER):
            lake.write(f'\n[[lean_lib]]\nname = "{module}"\n')
    files = closure(project, [ORDER + '.lean'], active_view='lakefile.toml')
    if files != prior['files'] | {n: digest(project / n) for n in ('ReadyTransaction.lean', ORDER + '.lean')}:
        raise ValueError('the complete closure must add precisely two pages')
    write_json(project / 'outer-plan.json', dict(root=ORDER, source=prior['source'], tree=prior['tree'], files=files))
    return files
