"""First public Save reconciliation evidence without stopping a role."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
from contextlib import closing
from hashlib import sha256
import json
import os
import sqlite3
import time

from _gate_a_startup_evidence import log_window, ready_host_log
from lifecycle_unload_scenario import unique_keys
from tools.system_acceptance import private_path, write_once

_PREFIX = 'checkpoint_save_diagnostic '
_SQL = {
    'capture': 'SELECT intent,budget FROM host_checkpoint_capture WHERE operation=?',
    'material': 'SELECT checkpoint,digest,reserved_bytes,phase FROM host_checkpoint_material WHERE operation=?',
    'failed': 'SELECT checkpoint,digest FROM host_checkpoint_material_failed WHERE operation=?',
    'release': 'SELECT 1 FROM host_checkpoint_capture_release WHERE operation=?',
}


def host_events(path, start, operation):
    if 'end' not in start:
        return dict(unavailable='initial_log_identity')
    window = log_window(path, offset=start['end'])
    if (window['device'], window['inode']) != (start['device'], start['inode']) or window['end'] < start['end']:
        return dict(unavailable='original_log_replaced')
    events = []
    for line in window.pop('text').splitlines():
        if len(line) > 4096 or not line.startswith(_PREFIX):
            continue
        try:
            event = json.loads(line.removeprefix(_PREFIX), object_pairs_hook=unique_keys)
        except ValueError:
            continue
        if isinstance(event, dict) and event.get('operation') == operation:
            events.append(event)
    # Keep both the first observed boundary and the latest focused evidence.
    return dict(window=window, matching_events=len(events), events=events[:32] + events[max(32, len(events)-32):])


def host_rows(path, operation, request):
    database = private_path(path)
    identity = database.lstat()
    operation_bytes = json.dumps({name: operation[name] for name in ('deployment', 'owner', 'window', 'sequence')},
                                 separators=(',', ':')).encode()
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True, timeout=0.25)) as conn:
        conn.execute('PRAGMA query_only=ON')
        conn.execute('BEGIN')
        rows = {stage: conn.execute(sql, (operation_bytes,)).fetchone() for stage, sql in _SQL.items()}
    if not os.path.samestat(identity, database.lstat()):
        raise ValueError('original host database changed')
    capture, material, failed, release = (rows[stage] for stage in _SQL)
    value = dict(database=dict(device=identity.st_dev, inode=identity.st_ino), released=release is not None)
    if capture is not None:
        intent, budget = capture
        parsed = json.loads(intent, object_pairs_hook=unique_keys)
        if parsed['operation'] != operation or parsed['request'] != request:
            raise ValueError('durable capture belongs to a different Save')
        value['capture'] = dict(intent_sha256=sha256(intent).hexdigest(), budget=budget)
    if material is not None:
        checkpoint, digest, reserved, phase = material
        value['material'] = dict(checkpoint=checkpoint, digest=digest.hex(), reserved_bytes=reserved, phase=phase)
    if failed is not None:
        checkpoint, digest = failed
        value['failed'] = dict(checkpoint=checkpoint, digest=digest.hex())
    return value


class SaveDiagnostic:
    def __init__(self, runtime, operation, request, *, output=None):
        self.root = runtime.root if output is None else output
        self.logs = runtime.services.processes.logs
        self.database = runtime.services.native_pools[0]['database']
        self.operation = operation
        self.request = request
        self.start = ready_host_log(self.logs)

    def snapshot(self, label, view=None):
        observed = dict(operation=self.operation, observed_unix_ns=time.time_ns(), view=view)
        for name, read in (
            ('host_log', lambda: host_events(self.logs/'host-0.log', self.start, self.operation)),
            ('sqlite', lambda: host_rows(self.database, self.operation, self.request)),
        ):
            try:
                observed[name] = read()
            except (OSError, ValueError, sqlite3.Error) as error:
                observed[name] = dict(unavailable=type(error).__name__)
        write_once(self.root/f'gate-a-save-{label}.json', observed)
        return label
