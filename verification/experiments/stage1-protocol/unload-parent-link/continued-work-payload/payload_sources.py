"""Join the original source-record projection and the recovered-question provider on their common types."""
import json
import re
import sys

from payload_input import HERE, ROOT, FULL, GETTER

sys.path.insert(0, str(HERE.parent / 'continued-work-receipt'))
import check_guard as guard

binding = guard.check_plan.binding
history = guard.HISTORY
key_provider = binding.load('payload_key_provider', HERE.parent / 'continued-record-selection/provider.py')
SYMBOL = 'sandproof_controller_service::controller::lifecycle_inbox::source_work'
GET_FULL = 'controller.lifecycle_inbox.source_work.full.SourceWorkRecord.full_capture'
GET_SANDBOX = 'model.World.sandbox_record'
PROOF = 'SourceRecordProjectionsProof'
PROJECTION_INPUTS = 'b7a3a6ac27bb548c4860c9ce836746bef53f5d710a4c0b2a07f1f3c2a155f1b3'
ROOT_MODULE = 'RecoveredPayloadWrong'
SWAPPED_INPUTS = '565b58c09c385dcb9011bcced4e1b282a333a507f1d1780b7fb562c0f9097402'


def declaration(data, name):
    pattern = rb'^def ' + re.escape(name.encode()) + rb'\n.*?(?=\n\n)'
    blocks = re.findall(pattern, data, re.M | re.S)
    if len(blocks) != 1:
        raise ValueError('expected one complete generated declaration for ' + name)
    return blocks[0]


def render(file, marker, body):
    template = (HERE / (file + '.in')).read_bytes()
    if template.count(marker) != 1:
        raise ValueError('expected one insertion point for ' + file)
    return template.replace(marker, body)


def mapping(entries, raw_name, lean_name, module, filename):
    rows = [r for r in entries if r['rust_name'] == raw_name]
    if len(rows) != 1:
        raise ValueError('ambiguous or absent method: ' + raw_name)
    entry = rows[0]
    if (not entry['is_local'] or entry['is_opaque'] or entry['lean_name'] != lean_name
            or entry['lean_file'] != module or entry['source']['file'] != filename):
        raise ValueError('different or hidden generated method: ' + raw_name)
    return entry


def projections(original, proofs, out, files):
    generated, key = key_provider.admitted_key(original, out, binding.load)
    entries = json.loads((original / 'generated/translation.json').read_bytes())['functions']
    entry = mapping(entries, SYMBOL + '::full::{' + SYMBOL + '::SourceWorkRecord}::full_capture',
                    'SandproofSourceRecordProjections.' + GET_FULL, 'SandproofSourceRecordProjections/Funs.lean', str(FULL))
    view = json.loads((original / 'actual.llbc').read_bytes())['translated']
    decl, = [d for d in view['fun_decls'] if d and d['def_id'] == entry['def_id']]
    span = decl['item_meta']['span']['Untagged']['data']
    source = view['files'][span['file_id']]
    start, end = entry['source']['begin_line'], entry['source']['end_line']
    if (decl['item_meta']['opacity'] != 'Transparent' or 'Structured' not in decl['body']
            or source['name'].get('Local') != str(FULL) or (span['beg']['line'], span['end']['line']) != (start, end)
            or b'\n'.join(source['contents'].encode().splitlines()[start-1:end]) != GETTER
            or b'\n'.join((ROOT / FULL).read_bytes().splitlines()[start-1:end]) != GETTER):
        raise ValueError('expected the same transparent Full getter in the archived and current Rust')

    inventory = binding.closure(proofs, [PROOF + '.lean'], active_view='lakefile.toml')
    guard.check_plan.check_inventory(inventory, 211, PROJECTION_INPUTS)
    for name, checksum in inventory.items():
        data = guard.accessor.normalized(name, history.sources.checked(proofs / name, checksum))
        if files.setdefault(name, data) != data:
            raise ValueError('different common record projection input: ' + name)
    body = declaration(generated, GET_FULL)
    if files['SourceRecordProjectionsView.lean'].count(body) != 1:
        raise ValueError('the original projection proof must use the same complete Charon/Aeneas declaration')
    files['RetainedFullActual.lean'] = render('RetainedFullActual.lean', b'-- INSERT FULL GETTER', body)
    return key


def sandbox(files):
    view = guard.caller_view
    view.install(files, history)
    # view.install verifies the manifest against its fixed revision.
    manifest = (ROOT / 'verification/capture-caller-inputs.sha256').read_text().splitlines()
    sums = {name: h for h, name in (line.split('  ', 1) for line in manifest)}
    history.sources.checked(ROOT / 'controller-core/src/store.rs', sums['controller-core/src/store.rs'])
    entries = json.loads((ROOT / view.RAW / 'translation.json').read_bytes())['functions']
    entry = mapping(entries, 'sandbox_controller_core::model::{sandbox_controller_core::model::World}::sandbox_record',
                    'CaptureCallerRust.sandbox_controller_core.' + GET_SANDBOX, 'CaptureCaller/Funs.lean',
                    'controller-core/src/model.rs')
    loc = entry['source']
    rust = (ROOT / loc['file']).read_text().splitlines()[loc['begin_line']-1:loc['end_line']]
    if rust != ['    pub fn sandbox_record(&self, sandbox: SandboxId) -> Option<&SandboxRecord> {',
                '        self.sandboxes.get(&sandbox)', '    }']:
        raise ValueError('the recovered World and the original sandbox lookup differ')
    body = declaration(files[entry['lean_file']], GET_SANDBOX)
    files['RecoveredWorldView.lean'] = render('RecoveredWorldView.lean', b'-- INSERT WORLD SANDBOX ACCESSOR', body)


def compose(parent, wrong_parent, original, proof, output):
    files = guard.merged_normal(parent, 'original', None)
    other = binding.closure(wrong_parent, ['RecoveredQuestionWrong.lean'], active_view='lakefile.toml')
    guard.check_plan.check_inventory(other, 271, SWAPPED_INPUTS)
    for name, checksum in other.items():
        value = history.sources.checked(wrong_parent / name, checksum)
        if files.setdefault(name, value) != value:
            raise ValueError('different common input for the real swapped constructor: ' + name)
    key = projections(original, proof, output, files)
    sandbox(files)
    for name in ('RecoveredEndEquality', 'RecoveredReceiptGuard'):
        files[name + '.lean'] = (guard.HERE / (name + '.lean.in')).read_bytes()
    for name in ('RetainedFullField', 'RetainedFullConnection', 'RecoveredSandboxLookup',
                 'RecoveredSandboxWitness', 'RecoveredQuestionPayload', ROOT_MODULE):
        files[name + '.lean'] = (HERE / (name + '.lean.in')).read_bytes()
    return history.select(files, ROOT_MODULE), key
