"""Re-elaborate the existing clone lemmas on the current generated request types."""
import hashlib
import json
import re

from check_rows import HERE, LIB, ROOT
from clone_profile import CLONE, GROUPS, lean_type

RESTORE = HERE.parents[1] / 'restore-work'
REFERENCE = ROOT / 'verification/aeneas/stage1-protocol/restore-work/correct/SandproofRestoreWork'
NEW_TYPES = {'sandbox_controller_core.capture.continuation.' + n for n in ('CaptureSealEnd', 'CaptureWorkEnd', 'CaptureWorkEndReceipt')} | {
    'capture.continuation.OriginalContinueWorkRequest'}
NEW_METHODS = {name + CLONE for name in ('sandbox_controller_core.capture.continuation.OriginalContinueIdentity',
               'sandbox_controller_core.capture.continuation.CaptureWorkEndReceipt', 'capture.continuation.OriginalContinueWorkRequest')}


def checked(path, expected):
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError('different clone provider: ' + str(path))
    return data


def declarations(text):
    bodies = {}
    for block in re.split(r'(?=^/-- |^end \w+$)', text, flags=re.M):
        found = re.search(r'^(?:def|structure|inductive|impl_def)\s+([\w.]+)\b', block, flags=re.M)
        if found:
            name = found[1]
            if name in bodies:
                raise ValueError('ambiguous generated declaration: ' + name)
            bodies[name] = block[found.start():].strip()
    return bodies


def reuse(generated):
    prior = json.loads((HERE.parent / 'refound-work-key/inputs.json').read_bytes())
    inventory = json.loads(checked(RESTORE / 'inventory.json', prior['policy_clone']['inventory']))
    for group in ('inputs', 'providers'):
        for name, digest in inventory[group].items():
            checked(ROOT / name, digest)
    types = {lean_type(mod, n) for mod, _, clones, plain in GROUPS for n in (clones + ' ' + plain).split()}
    methods = {lean_type(mod, n) + CLONE for mod, _, clones, _ in GROUPS for n in clones.split()}
    for filename, names, new in [('Types.lean', types, NEW_TYPES), ('Funs.lean', methods, NEW_METHODS)]:
        old = declarations(checked(REFERENCE / filename, inventory['cases']['correct']['generated'][filename]).decode())
        current = declarations((generated / filename).read_text())
        if names - old.keys() != new or not names <= current.keys():
            raise ValueError('different historical clone coverage in ' + filename)
        if any(old[n] != current[n] for n in names - new):
            raise ValueError('changed historical clone body or type in ' + filename)
        if filename == 'Funs.lean':
            for element in ('sandbox_controller_core.model.Endpoint', 'sandbox_controller_core.model.Ipv4Cidr',
                            'sandproof_protocol.lifecycle.manifest.WritableDrive'):
                dictionary = element + '.Insts.CoreCloneClone'
                if old[dictionary] != current[dictionary]:
                    raise ValueError('different element clone dictionary: ' + dictionary)
    reused = json.loads((RESTORE / 'reuse.json').read_bytes())
    protocol = checked(ROOT / reused['provider'], reused['provider_sha256']).decode()
    source = RESTORE / 'RestoreWorkCloning.lean.in'
    restore = checked(source, inventory['templates'][source.relative_to(ROOT).as_posix()]).decode()
    needed = methods - NEW_METHODS - {'capture.SourceProcessIdentity' + CLONE}
    selected = []
    helpers = {'string_clone', 'vec_clone_exact'}
    for doc in (protocol, restore):
        for match in re.finditer(r'(?ms)^@\[simp\] theorem (\w+)\b.*?(?=\n\s*\n|\n@\[|\nend )', doc):
            body = match[0]
            if match[1] in helpers:
                helpers.remove(match[1])
            else:
                clones = needed.intersection(re.findall(r'\b([\w.]+\.Insts\.CoreCloneClone\.clone)\b', body))
                if not clones:
                    continue
                if len(clones) != 1:
                    raise ValueError('ambiguous clone proof: ' + match[1])
                needed -= clones
            selected.append(body)
    if needed or helpers:
        raise ValueError('missing original clone proofs: ' + str(sorted(needed | helpers)))
    return (f'import ReturnedProcess\nimport SandboxModel.Foundations.Cloning\nopen Aeneas Aeneas.Std {LIB}\n'
            'namespace SandboxModel.Stage1Protocol.ReturnedQuestion.Cloning\n' +
            'attribute [local simp] SandboxModel.Stage1Protocol.ReturnedProcess.clone_process\n' +
            '\n\n'.join(selected) + '\nend SandboxModel.Stage1Protocol.ReturnedQuestion.Cloning\n').encode()
