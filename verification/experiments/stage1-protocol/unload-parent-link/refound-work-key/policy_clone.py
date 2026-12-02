"""Materialize the registered restore-work policy clone and its exactness lemmas."""
import json
import re

from comparison import ROOT, STAGE, declaration

NAMESPACE = 'SandproofRestoreWorkRust'
MODEL = 'sandbox_controller_core.model.'
TYPES = ('Protocol', 'Endpoint', 'Ipv4Cidr', 'NetworkPolicy')


def source(checked, inventory_hash):
    folder = STAGE / 'restore-work'
    inventory = json.loads(checked(folder, 'inventory.json', inventory_hash))
    for path, digest in inventory['inputs'].items():
        checked(ROOT, path, digest)
    generated = ROOT / 'verification/aeneas/stage1-protocol/restore-work/correct/SandproofRestoreWork'
    digests = inventory['cases']['correct']['generated']
    types = checked(generated, 'Types.lean', digests['Types.lean']).decode()
    funs = checked(generated, 'Funs.lean', digests['Funs.lean']).decode()

    def template(name):
        path = (folder / (name + '.lean.in')).relative_to(ROOT).as_posix()
        return checked(ROOT, path, inventory['templates'][path]).decode()

    external = template('FunsExternal')
    symbol = 'alloc.string.String.Insts.CoreCloneClone.clone'
    string, = re.findall(r'^(@\[simp, rust_fun [^\n]+\]\ndef ' + re.escape(symbol) +
                         r' [^\n]+\n)', external, re.M)
    definitions = [declaration(types, MODEL + name, NAMESPACE) for name in TYPES]
    for name in TYPES:
        dictionary = MODEL + name + '.Insts.CoreCloneClone'
        definitions.append(declaration(funs, dictionary + '.clone', NAMESPACE))
        if name in ('Endpoint', 'Ipv4Cidr'):
            definitions.append(declaration(funs, dictionary, NAMESPACE))

    proofs = template('RestoreWorkCloning')
    names = ['vec_clone_exact', *['sandbox_controller_core_model_' + name + '_clone_exact' for name in TYPES]]
    selected = []
    for name in names:
        lemma, = re.findall(r'^(@\[simp\] theorem ' + re.escape(name) +
                            r'\b.*?)(?=\n(?:@\[|\n))', proofs, re.M | re.S)
        selected.append(lemma + '\n\n')
    return (f'import SandboxModel.Foundations.Cloning\nopen Aeneas Aeneas.Std Result\nnamespace {NAMESPACE}\n' +
            string + '\n' + ''.join(definitions) + f'end {NAMESPACE}\nopen {NAMESPACE}\n' +
            'namespace SandboxModel.Stage1Protocol.RestoreWork.NewCloning\n' + ''.join(selected) +
            'end SandboxModel.Stage1Protocol.RestoreWork.NewCloning\n').encode()
