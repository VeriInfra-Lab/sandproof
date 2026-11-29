"""Bind the published execution-origin capture to the transaction view's value types."""
import hashlib
import json
from pathlib import Path
import re

STAGE = Path(__file__).resolve().parent.parent
CAPTURE = STAGE / 'unload-base-provenance'
RAW = 'extraction/inbox-origin/SandproofUnloadInboxOrigin/'
MODEL = 'controller.lifecycle_inbox.model.'
PROTOCOL = 'sandproof_protocol.lifecycle.'
TYPES = {MODEL + 'Session', MODEL + 'Entry', PROTOCOL + 'request.LifecycleRequest',
         PROTOCOL + 'request.LifecycleOperation', PROTOCOL + 'authority.AcceptedLifecycleIntent'}


def value_declarations(source):
    declarations = {}
    for block in re.split(r'^/--', source, flags=re.M)[1:]:
        _, sep, definition = block.partition('-/')
        if not sep:
            raise ValueError('unterminated generated declaration comment')
        definition = definition.partition('\nend ')[0]
        match = re.search(r'^(structure|inductive)\s+(\S+)\s+where\b(.*)\Z', definition, re.M | re.S)
        if match:
            kind, name, fields = match.groups()
            if name in declarations:
                raise ValueError(f'duplicate generated value declaration: {name}')
            declarations[name] = kind + ' ' + ' '.join(fields.split())
    return declarations


def check_types(original, current):
    old, new = value_declarations(original), value_declarations(current)
    if old.keys() != TYPES:
        raise ValueError('unexpected original selector value types')

    def qualified(text):
        return re.sub(r'(?<![.\w])controller\.', 'sandproof_controller_service.controller.', text)

    for name, payload in old.items():
        if new.get(qualified(name)) != qualified(payload):
            raise ValueError(f'selector value declaration differs: {name}')


def install(project, pages):
    frozen = json.loads((CAPTURE / 'package-inputs.json').read_bytes())

    def original(name):
        data = (CAPTURE / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != frozen[name]:
            raise ValueError('original selector input changed: ' + name)
        return data

    raw_types = original(RAW + 'Types.lean').decode()
    raw_funs = original(RAW + 'Funs.lean')
    selected = STAGE / 'inbox-origin-selection'
    inventory = json.loads((selected / 'inventory.json').read_bytes())
    rust_files = set(re.findall(r"Source: '([^']+)'", raw_types + raw_funs.decode()))
    if rust_files != {'controller-service/src/controller/lifecycle_inbox/model.rs',
                      'sandbox-protocol/src/lifecycle/request.rs', 'sandbox-protocol/src/lifecycle/authority.rs'}:
        raise ValueError('selector Rust sources differ from the original capture')
    for name in rust_files:
        if hashlib.sha256((STAGE.parents[2] / name).read_bytes()).hexdigest() != inventory['production_inputs'][name]:
            raise ValueError('original selector Rust source changed: ' + name)
    current = project / 'verification/aeneas/stage1-protocol/request/SandproofStage1Request/Types.lean'
    check_types(raw_types, current.read_text())
    view = original('proof-inputs/CapturedInboxOrigin.lean.in')
    restored = view
    for before, after in [(b'import SandproofStage1Request.Funs', b'import SandproofUnloadInboxOrigin.Types'),
                          (b'namespace SandproofStage1RequestRust.sandproof_controller_service',
                           b'namespace SandproofUnloadInboxOrigin'),
                          (b'end SandproofStage1RequestRust.sandproof_controller_service',
                           b'end SandproofUnloadInboxOrigin')]:
        if restored.count(before) != 1:
            raise ValueError('selector namespace or import changed')
        restored = restored.replace(before, after)
    if restored != raw_funs:
        raise ValueError('selector function bodies differ from the raw extraction')

    # The original support and proofs keep every declaration, import and audit.
    # Supply both original modules at the support import used by the proof.
    def proof(name):
        data = (selected / (name + '.lean.in')).read_bytes()
        audits = re.findall(r'^#audit_controller_proof (\S+)$', data.decode(), re.M)
        if audits != inventory['audits'][name]:
            raise ValueError(f'original selector audit inventory changed: {name}')
        return data

    files = {
        'CapturedInboxOrigin': view,
        'InboxOriginArithmetic': proof('InboxOriginSupport'),
        'InboxOriginSupport': b'import SandboxModel.Lifecycle.Protocol.InboxOriginArithmetic\n'
                              b'import SandboxModel.Lifecycle.Protocol.CapturedInboxOrigin\n',
        'InboxOriginProofs': proof('InboxOriginProofs'),
    }
    for name, data in files.items():
        with (project / pages / (name + '.lean')).open('xb') as stream:
            stream.write(data)
