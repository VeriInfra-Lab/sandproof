"""Load the actual three-field Rust comparator and its existing correctness lemma."""
import json
from pathlib import Path
import re

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[4]
STAGE = HERE.parent.parent
MATCH = STAGE / 'source-work-match'
NAMESPACE = 'SandproofSourceWorkMatchRust'
IDS = ('SandboxId', 'TenantId', 'OperationId')
LOCAL = 'controller.internal_inbox.model.InternalLocalBinding'


def declaration(text, name, namespace=NAMESPACE):
    blocks = re.split(r'(?=^/-- |^end ' + namespace + r'$)', text, flags=re.M)
    found = [block for block in blocks if re.search(
        r'^(?:def|structure|inductive|impl_def)\s+' + re.escape(name) + r'(?=\s|:)', block, re.M)]
    if len(found) != 1:
        raise ValueError('expected one complete generated declaration: ' + name)
    return found[0].rstrip() + '\n\n'


def lemma(text, name):
    match, = re.findall(r'^theorem ' + re.escape(name) + r'\b.*?(?=\n\n)', text, re.M | re.S)
    return match + '\n\n'


def source(checked):
    inventory = json.loads((MATCH / 'inventory.json').read_bytes())
    for path, expected in inventory['inputs'].items():
        checked(ROOT, path, expected)
    directory = ROOT / 'verification/aeneas/stage1-protocol/source-work-match/correct/SandproofSourceWorkMatch'
    def generated(stem):
        return checked(directory, stem + '.lean', inventory['generated']['correct'][stem + '.lean']).decode()
    def template(stem):
        path = (MATCH / (stem + '.lean.in')).relative_to(ROOT).as_posix()
        return checked(ROOT, path, inventory['templates'][path]).decode()

    types, funs = generated('Types'), generated('Funs')
    ids = ['sandbox_controller_core.ids.' + n for n in IDS]
    defs = ''.join(declaration(types, name) for name in [*ids, LOCAL])
    defs += ''.join(declaration(funs, name + '.Insts.CoreCmpPartialEq' + suffix + '.eq')
                    for name, suffix in zip([*ids, LOCAL], [*IDS, 'InternalLocalBinding'], strict=True))
    scalar = template('ScalarEquality')
    scalars = ''.join(lemma(scalar, 'core_' + n + '_id_eq') for n in ('sandbox', 'tenant', 'operation'))
    return (f'import Aeneas\nopen Aeneas Aeneas.Std Result\nnamespace {NAMESPACE}\n\n' + defs +
            f'end {NAMESPACE}\nopen {NAMESPACE}\nnamespace SandboxModel.Stage1Protocol.SourceWorkMatch\n' +
            'namespace RequestEquality\n' + lemma(template('RequestEquality'), 'ok_and') + 'end RequestEquality\n' +
            'namespace Scalars\n' + scalars + 'end Scalars\nnamespace SourceData\nopen Scalars\n' +
            lemma(template('AnchorData'), 'local_eq') + 'end SourceData\nend SandboxModel.Stage1Protocol.SourceWorkMatch\n').encode()
