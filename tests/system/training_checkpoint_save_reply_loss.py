"""Bind the existing authenticated relay to one original phase-2 training Save."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import time

from _gate_a_saved_b import verify_material_version
from _save_receipt_barrier import SaveReceiptBarrier, whole_root_save_material
from _training_checkpoint_stores import Stores
from lifecycle_unload_receipt_loss import UnloadReceiptRestart
from lifecycle_unload_runtime import remaining
from tools.single_host_storage import mount_info
from tools.system_acceptance import digest, json_file, private_path, write_once
from training_checkpoint_acceptance import require

SNAPSHOT_BYTES = 64 * 1024**2


class SaveReplyLoss:
    def __init__(self, runtime, deadline):
        require(runtime.receipt_restart is None, 'one isolated mTLS fault fixture required')
        self.runtime, self.deadline = runtime, deadline
        self.output = private_path(runtime.root, directory=True) / 'save-reply-loss'
        self.output.mkdir(mode=0o700)
        self.require_lease()
        self.adapter = UnloadReceiptRestart(runtime)
        self.gate = SaveReceiptBarrier(self.adapter.node)
        self.adapter.relay.save_receipt_gate = self.gate
        try:
            runtime.configs = runtime.role_configuration_facts()
            self.adapter.start(deadline)
        except BaseException:
            self.adapter.close()
            raise
        self.held = None
        write_once(self.output/'relay.json', self.adapter.relay.facts())

    def require_lease(self):
        for name in ('paused', 'exclusive-host'):
            require(json_file(private_path(self.runtime.args.ci_state_root/name), 4096) == {'e2e': self.runtime.lease.identity},
                    'original exclusive host lease changed')

    def arm(self, client, request, key):
        self.require_lease()
        services = self.runtime.services
        self.processes = services.processes.observe()
        host = services.host_configs[0]
        self.store = Stores(dict(create=client.create_acceptance, database=host['native']['database'],
                                 node=self.adapter.node, redis=services.center_config['redis']), self.deadline)
        self.root = private_path(Path(self.runtime.scope_profile['root']), directory=True)
        self.mount = mount_info(self.store.database)
        require(self.mount == mount_info(self.root) and self.mount['fstype'] == 'xfs'
                and self.mount['target'] == self.runtime.quota['mount']
                and self.store.database.is_relative_to(self.mount['target']) and not self.store.matching(key),
                'original isolated XFS mount and fresh Save required')
        self.gate.arm(key, request, client.current_acceptance, self.deadline)
        write_once(self.output/'armed.json', dict(operation=key, request=request, mount=self.mount,
                                                host=self.processes['host-0']))

    def wait(self, event):
        while not event.wait(timeout=min(.05, remaining(self.deadline))):
            self.adapter._healthy()
        self.adapter._healthy()

    def sqlite_evidence(self, filename, receipt):
        self.require_lease()
        require(self.mount == mount_info(self.root) == mount_info(self.store.database),
                'original trial mount changed during Save')
        intent = receipt['intent']
        path = self.output/filename

        def snapshot(conn):
            row = conn.execute('SELECT operation,plan,digest,reserved_bytes,seal,phase '
                               'FROM host_checkpoint_material WHERE checkpoint=?',
                               (intent['checkpoint'],)).fetchone()
            require(row is not None, 'original Host reply has no durable material row')
            key, plan, checksum, size, seal, phase = row
            manifest = bytes(receipt['manifest']).hex()
            document = json.loads(plan)
            material = whole_root_save_material(receipt['whole_root_material'])
            require(phase == 2 and json.loads(key) == intent['operation']
                    and json.loads(bytes(document['accepted_request'])) == intent
                    and document['whole_root_material'] == material
                    and checksum.hex() == manifest == hashlib.sha256(plan).hexdigest()
                    and size == receipt['reserved_bytes'], 'original phase-2 identity differs')
            verify_material_version(conn, document, material)
            end = 2 + int.from_bytes(seal[:2], 'big')
            require(len(seal) == 8192 and 2 < end <= len(seal) and not any(seal[end:]),
                    'original phase-2 seal invalid')
            sealed = json.loads(seal[2:end])
            [(capture_operation, capture_intent)] = conn.execute(
                'SELECT operation,intent FROM host_checkpoint_capture LIMIT 2').fetchall()
            require(json.loads(capture_operation) == intent['operation'], 'different original capture row')
            capture_sha = hashlib.sha256(capture_intent).hexdigest()
            directory = private_path(self.root/('adopted-'+manifest), directory=True)
            original = directory.stat()
            require(sealed['directory'] == dict(device=original.st_dev,inode=original.st_ino)
                    and sorted(item.name for item in directory.iterdir()) ==
                    sorted(str(i) for i in range(len(sealed['files']))),
                    'original adopted directory or inventory changed')
            for index, item in enumerate(sealed['files']):
                info = private_path(directory / str(index)).lstat()
                require((info.st_dev,info.st_ino,info.st_size) == (item['device'],item['inode'],item['len'])
                        and divmod(info.st_mtime_ns, 10**9) == (item['mtime'],item['mtime_ns'])
                        and divmod(info.st_ctime_ns, 10**9) == (item['ctime'],item['ctime_ns']),
                        'original adopted material inode or seal timestamps differ')
            require(conn.execute('PRAGMA page_count').fetchone()[0]
                    * conn.execute('PRAGMA page_size').fetchone()[0] <= SNAPSHOT_BYTES,
                    'original SQLite evidence exceeds trial budget')
            os.close(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600))
            with closing(sqlite3.connect(path)) as dest:
                conn.backup(dest, pages=32, progress=lambda *_: remaining(self.deadline))
            with path.open('rb') as stream:
                os.fsync(stream.fileno())
            return dict(database_sha256=digest(path), manifest_sha256=manifest, phase=phase,
                        database_identity=dict(zip(('device','inode'),self.store.identity,strict=True)),
                        adopted_directory=sealed['directory'], capture_sha256=capture_sha)

        return self.store.host(snapshot)

    def lose(self, routes, request, key):
        self.wait(self.gate.ready)
        attempt = next(row for row in self.gate.snapshot() if row.get('disposition') == 'held')
        path = routes.query_path(request)
        client = routes.lifecycle
        held = self.sqlite_evidence('held.sqlite', attempt['reply'])
        [record] = self.store.matching(key)
        pending = client.read_json('GET', path, key=client.owner_key)
        require(record['plan']['operation'] == key and record['plan']['request'] == request
                and record['progress']['state'] == 'claimed' and pending['operation'] == key
                and pending['outcome']['state'] in ('pending','reconciling'),
                'original public Save reached a terminal state before the fault')
        self.held = dict(held, redis_record=record, authority=self.store.last_read,
                         public=pending, public_ready=False, attempt_id=attempt['id'],
                         observed_ns=time.monotonic_ns())
        write_once(self.output/'held.json', self.held)
        self.gate.discard(attempt['id'])
        self.wait(self.gate.drained)
        write_once(self.output/'discarded.json', dict(operation=key, attempts=self.gate.snapshot()))
        self.gate.recover()

    def finish(self, saved):
        routes, client = saved.routes, saved.client
        key = saved.key
        bundle = saved.bundle
        request = bundle['save']['request']
        self.wait(self.gate.delivered)
        attempts = self.gate.complete_attempts()
        [delivery] = [row for row in attempts if row.get('disposition') == 'delivered']
        require(self.gate.phase == 'complete' and self.held is not None
                and self.runtime.services.processes.observe() == self.processes,
                'original Save role processes changed before response-loss readback')
        final = self.sqlite_evidence('final.sqlite', delivery['reply'])
        require(final['database_identity'] == self.held['database_identity']
                and final['adopted_directory'] == self.held['adopted_directory']
                and final['manifest_sha256'] == self.held['manifest_sha256']
                and final['capture_sha256'] == self.held['capture_sha256'],
                'same-key Observe changed original phase-2 material')
        # save_current already sent the successful exact replay once.
        replay = dict(request=request, acceptance=bundle['save']['acceptance'], result=bundle['save']['result'])
        changed = dict(request,action=dict(request['action'],
                        expected=dict(request['action']['expected'],version=request['action']['expected']['version']+1)))
        status, _ = client.call('POST', routes.path(changed), key=client.owner_key, body=changed)
        require(status == 409 and routes.wait(request) == replay['result'], 'same-key changed Save was not rejected')
        public = dict(final, observed_ns=time.monotonic_ns(), view=replay['result'], same_request=replay['request'],
                      same_acceptance=replay['acceptance'], same_view=replay['result'], different_request_status=status)
        facts = self.adapter.relay.facts()
        result = dict(operation=key, held=self.held, public=public, attempts=attempts,
                      host_leaf_sha256=facts['host_leaf_sha256'], center_leaf_sha256=facts['center_leaf_sha256'],
                      source_bundle_sha256=saved.pin, fault='host-mtls-reply-loss', role_restarted=False,
                      measured_material_reads=False, mount=self.mount)
        write_once(self.output/'transport.json', result)
        fault = next(row for row in attempts if row.get('peer_open_at_discard'))
        return dict(transport_sha256=digest(self.output/'transport.json'),
                    faulted_call='observe' if fault['call']['observe'] else 'execute',
                    measured_material_reads=False)

    def close(self):
        try:
            phase = self.gate.phase
            self.gate.cancel()
            if not (self.output/'transport.json').exists():
                write_once(self.output/'incomplete.json', dict(phase=phase,
                           attempts=self.gate.snapshot(), certified_loss=False))
        finally:
            self.adapter.close()
