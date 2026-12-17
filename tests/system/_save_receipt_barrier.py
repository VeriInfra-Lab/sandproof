"""One protected training Save fault on the existing test-only mTLS relay."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
from copy import deepcopy
import hashlib
import http.client
import json
import select
import threading
import time

from _internal_fault_relay import _bytes, _fields, _u64, read_body
from tools.system_acceptance import unique_keys
from training_checkpoint_acceptance import require

SAVE_PATH = '/internal/checkpoint-save'
SAVE_LIMIT = 8192
MATERIAL_FIELDS = 'template base tool writer_runtime mount_rules capture_policy'


def whole_root_save_material(value):
    """Validate WholeRootSaveMaterial from sandbox_protocol::checkpoint::host."""
    material = _fields(value, MATERIAL_FIELDS)
    for digest in material.values():
        _bytes(digest, size=32)
        require(any(digest), 'empty original whole-root material digest')
    return material


class SaveReceiptBarrier:
    def __init__(self, node):
        self.node = deepcopy(node)
        self.lock = threading.Lock()
        self.ready = threading.Event()
        self.release = threading.Event()
        self.drained = threading.Event()
        self.delivered = threading.Event()
        self.armed = None
        self.dispatch = None
        self.attempts = []
        self.held_peers = {}
        self.phase = 'new'

    def arm(self, key, request, parent, deadline):
        require(self.phase == 'new' and key['deployment'] == self.node['deployment_id']
                and request['action']['kind'] == 'checkpoint'
                and (key['window'], key['sequence']) == (request['window'], request['sequence'])
                and time.monotonic() < deadline, 'one original Save fault required')
        self.armed = deepcopy((key, request, parent))
        self.deadline = deadline
        self.phase = 'holding'

    def begin(self, call):
        with self.lock:
            require(self.phase in ('holding', 'dropping', 'recovering') and len(self.attempts) < 16,
                    'Save receipt gate is inactive or exhausted')
            _fields(call, 'dispatch observe')
            dispatch = _fields(call['dispatch'], 'intent parent')
            intent = dispatch['intent']
            _fields({'physical_parents': [], **intent}, 'operation request node checkpoint template_revision scope '
                    'storage_bytes lifecycle_version checkpoint_expires_at_ms physical_parents')
            key, request, parent = self.armed
            actual = dispatch['parent']
            execution = request['action']['expected']['execution']
            require(type(call['observe']) is bool and call['observe'] == bool(self.attempts)
                    and intent['operation'] == key and intent['request'] == request
                    and intent['node'] == actual['node'] == self.node
                    and intent['scope'] == 'training-whole-root-v1' and intent.get('physical_parents', []) == []
                    and actual['session'] == parent['session'] == execution['session']
                    and actual['incarnation'] == execution['incarnation']
                    and actual['operation'] == parent['key'] != key
                    and actual['accepted_version'] == parent['accepted_version'] == intent['lifecycle_version']
                    and actual['operation']['owner'] == key['owner']
                    and _u64(intent['storage_bytes'], positive=True) > 0,
                    'wrong original Save key, dispatch or execution')
            if self.dispatch is None:
                self.dispatch = deepcopy(dispatch)
            require(dispatch == self.dispatch, 'recovery changed original Save dispatch')
            row = dict(id=len(self.attempts)+1, path=SAVE_PATH, call=deepcopy(call))
            self.attempts.append(row)
            return row

    @staticmethod
    def peer_open(connection):
        # The original request was completely drained. Readability or EOF
        # before a response means we cannot attest an active waiting peer.
        try:
            return not connection.pending() and not select.select([connection], [], [], 0)[0]
        except (OSError, ValueError):
            return False

    def adopted(self, row, reply, raw, connection):
        _fields(reply, 'intent manifest adoption reserved_bytes physical_parents whole_root_material')
        whole_root_save_material(reply['whole_root_material'])
        intent = self.dispatch['intent']
        for name in ('manifest', 'adoption'):
            _bytes(reply[name], size=32)
            require(any(reply[name]), 'empty original Save evidence')
        require(reply['intent'] == intent and reply['physical_parents'] == intent.get('physical_parents', [])
                and 0 < _u64(reply['reserved_bytes']) <= intent['storage_bytes'],
                'different original adoption')
        with self.lock:
            canonical = next((other['reply'] for other in self.attempts if other.get('reply')), reply)
            require(reply == canonical, 'original adopted reply changed across Observe')
            row.update(backend_status=200, reply=reply, raw_reply_utf8=raw.decode('utf-8'),
                       raw_reply_sha256=hashlib.sha256(raw).hexdigest(), received_ns=time.monotonic_ns())
            if not self.peer_open(connection):
                row.update(disposition='peer_gone', resolved_ns=time.monotonic_ns(),
                           forwarded_header_bytes=0, forwarded_body_bytes=0)
                return False
            if self.phase == 'recovering':
                require(row['call']['observe'] and not any(other.get('disposition') == 'delivered'
                        for other in self.attempts), 'only one Observe may deliver the adoption')
                self.phase = 'delivering'
                return True
            require(self.phase in ('holding', 'dropping'), 'unexpected successful reply after recovery')
            row['disposition'] = 'held'
            self.held_peers[row['id']] = connection
            self.ready.set()
        require(self.release.wait(timeout=min(60, max(0, self.deadline-time.monotonic()))),
                'held Save reply did not reach its explicit disposition')
        with self.lock:
            require(self.phase == 'dropping', 'Save loss was cancelled or became unknown')
            self.held_peers.pop(row['id'])
            row.update(disposition='discarded', resolved_ns=time.monotonic_ns(),
                       forwarded_header_bytes=0, forwarded_body_bytes=0)
            if not any(other.get('disposition') == 'held' for other in self.attempts):
                self.drained.set()
        return False

    def discard(self, primary):
        with self.lock:
            require(self.phase == 'holding' and self.ready.is_set(), 'real Host adoption was never held')
            require(primary in self.held_peers and self.peer_open(self.held_peers[primary]),
                    'original center TLS peer was already closed before explicit response loss')
            self.attempts[primary-1]['peer_open_at_discard'] = True
            self.phase = 'dropping'
            self.release.set()

    def recover(self):
        with self.lock:
            require(self.phase == 'dropping' and self.drained.is_set()
                    and not any(row.get('disposition') == 'held' for row in self.attempts),
                    'held Save replies have not drained')
            self.phase = 'recovering'

    def cancel(self):
        with self.lock:
            if self.phase != 'complete':
                self.phase = 'cancelled'
            self.release.set()

    def complete_attempts(self):
        with self.lock:
            require(self.phase == 'complete' and all('disposition' in row for row in self.attempts),
                    'original Save attempts have not reached a recorded outcome')
            return deepcopy(self.attempts)

    def snapshot(self):
        with self.lock:
            return deepcopy(self.attempts)

    def forward(self, handler, make_backend):
        body = read_body(handler.rfile, handler.headers, limit=SAVE_LIMIT)
        row = self.begin(json.loads(body, object_pairs_hook=unique_keys))
        backend = make_backend()
        try:
            backend.request('POST', SAVE_PATH, body=body,
                            headers={'Content-Length': str(len(body)), 'Content-Type': 'application/json',
                                     'Connection': 'close'})
            response = backend.getresponse()
            raw = response.read(SAVE_LIMIT+1)
        except (OSError, http.client.HTTPException):
            sent = handler._reply(503, [], b'')
            with self.lock:
                row.update(backend_status=None, reply=None, disposition='unavailable',
                           forwarded_header_bytes=sent[0], forwarded_body_bytes=sent[1])
            return
        finally:
            backend.close()
        with self.lock:
            row.update(backend_status=response.status, backend_body_bytes=len(raw))
        try:
            require(len(raw) <= SAVE_LIMIT, 'original Save response exceeds protocol budget')
            reply = json.loads(raw, object_pairs_hook=unique_keys) if response.status == 200 else None
        except ValueError:
            with self.lock:
                row['response_failure'] = 'decode'
            raise
        if reply is None:
            if response.status not in (200, 503):
                with self.lock:
                    row['response_failure'] = 'status'
                raise ValueError('original Save returned unexpected HTTP status')
            sent = handler._reply(response.status, [], raw)
            with self.lock:
                row.update(backend_status=response.status, reply=None,
                           disposition='pending' if response.status == 200 else 'unavailable',
                           forwarded_header_bytes=sent[0], forwarded_body_bytes=sent[1])
            return
        try:
            deliver = self.adopted(row, reply, raw, handler.connection)
        except ValueError:
            with self.lock:
                row['response_failure'] = 'adoption'
            raise
        if not deliver:
            handler.close_connection = True
            return
        header, payload = handler._reply(200, [('Content-Type', 'application/json')], raw)
        require(header > 0 and payload == len(raw), 'same-key Observe response delivery unconfirmed')
        with self.lock:
            row.update(disposition='delivered', resolved_ns=time.monotonic_ns(),
                       forwarded_header_bytes=header, forwarded_body_bytes=payload)
            self.phase = 'complete'
            self.delivered.set()
