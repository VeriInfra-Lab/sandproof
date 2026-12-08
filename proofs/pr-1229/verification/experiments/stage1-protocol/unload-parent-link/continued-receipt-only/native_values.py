"""Render selected decoded values from the exact unsealed SQLite image used by both Rust readers."""
import hashlib
import json
import sqlite3
from contextlib import closing


def compact(value):
    return json.dumps(value, separators=(',', ':'), ensure_ascii=False).encode()


def fixture(database):
    with closing(sqlite3.connect(database.resolve(strict=True).as_uri() + '?mode=ro&immutable=1', uri=True)) as db:
        (raw, digest), = db.execute('SELECT state_json, sha256 FROM controller_source_work_records WHERE work_key IS NOT NULL')
        commands = [json.loads(blob)['input'].get('Capture', {}) for blob, in db.execute('SELECT input_json FROM controller_inputs')]
    saved, = (item['PrepareOriginalContinue'] for item in commands if 'PrepareOriginalContinue' in item)
    if digest != hashlib.sha256(raw).digest() or compact(json.loads(raw)) != raw:
        raise ValueError('expected the native fixture’s intact compact source row')
    r = json.loads(raw)
    anchor, cap = r['work']['anchor'], r['capture']
    identity, receipt = saved['identity'], saved['end_receipt']
    end, full = cap['end'], cap['full']
    if (end != {'state': 'never_released', 'full_work_binding': receipt['work_binding'], 'seal_action': None}
            or receipt['end'] != {'NeverReleased': {'seal': None}}
            or list(hashlib.sha256(compact(end)).digest()) != receipt['end_binding']
            or any(cap[k] is not None for k in ('action', 'worker', 'completed', 'material_bytes'))
            or identity['key'] != dict(sandbox=anchor['local']['sandbox'], operation=cap['operation'])
            or identity['generation'] != anchor['native']['generation'] or identity['vm'] != anchor['native']['current_vm']):
        raise ValueError('different saved receipt, source row or original identity in the SQLite fixture')
    return dict(sandbox=identity['key']['sandbox'], operation=cap['operation'], epoch=identity['epoch'],
                generation=identity['generation'], savedVm=identity['vm'], otherVm=identity['vm'] ^ 1,
                stateBytes=full['state_bytes'], memoryBytes=full['memory_bytes'], diskBytes=full['disk_bytes'],
                apiTimeout=full['api_timeout_ms'], workerTimeout=full['worker_timeout_ms'],
                reserved=cap['reserved_material_bytes'], encodedBytes=len(compact(cap)),
                workBinding=receipt['work_binding'], endBinding=receipt['end_binding'])


def module(values):
    lines = ['import Aeneas', '', 'open Aeneas Aeneas.Std', 'namespace ReceiptVmInput', '']
    for name, value in values.items():
        if name in ('workBinding', 'endBinding'):
            if not isinstance(value, list) or len(value) != 32 or any(type(v) is not int or not 0 <= v < 256 for v in value):
                raise ValueError('expected a 32-byte digest')
            elements = ', '.join(str(v) + '#u8' for v in value)
            lines.append(f'def {name} : Array U8 32#usize := Array.make 32#usize [{elements}] (by decide)')
        else:
            if type(value) is not int or not 0 <= value < 2**64:
                raise ValueError('expected a native unsigned integer')
            typ, suffix = ('Usize', 'usize') if name == 'encodedBytes' else ('U64', 'u64')
            lines.append(f'def {name} : {typ} := {value}#{suffix}')
    return ('\n'.join(lines) + '\n\nend ReceiptVmInput\n').encode()
