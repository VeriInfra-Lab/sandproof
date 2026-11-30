"""Regression checks for the public Gate B transport and SQLite observer."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

from _training_checkpoint_routes import CheckpointRoutes
from lifecycle_unload_scenario import PREFIX, PublicUnloadScenario
from training_checkpoint_gate_b import Stores


class GateBTests(unittest.TestCase):
    def test_detached_fork_is_sent_once_then_only_queries_original_key(self):
        seen = []
        key = dict(deployment='deployment', owner='1', window=4, sequence=2)
        final = dict(operation=key, outcome=dict(state='ready', completion=dict(kind='forked', branches=[])))

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                seen.append((self.command, self.path, self.headers['X-API-Key'], body))
                self.send_response(202)
                self.end_headers()

            def do_GET(self):
                seen.append((self.command, self.path, self.headers['X-API-Key']))
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps(final).encode())

        with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                client = PublicUnloadScenario(f'http://127.0.0.1:{server.server_port}', 'owner', 'other',
                                              key['deployment'], time.monotonic() + 5)
                client.window = key['window']
                routes = CheckpointRoutes(client)
                request = routes.request(key['sequence'], dict(kind='fork', source=dict(
                    kind='checkpoint', checkpoint='B'), count=2))
                routes.submit_without_reply(request)
                self.assertEqual(routes.wait(request, awaiting_acceptance=True), final)
            finally:
                server.shutdown()
                thread.join(timeout=5)
        self.assertEqual(seen, [
            ('POST', PREFIX + '/checkpoints/B/branch-batches', 'owner', request),
            ('GET', PREFIX + '/operations/4/2', 'owner'),
        ])

    def test_original_sqlite_reader_rejects_another_saved_manifest(self):
        key = dict(deployment='d', owner='1', window=1, sequence=3)
        node = dict(deployment_id='d', node_id='runtime')
        store = Stores.__new__(Stores)
        store.node, store.deadline = node, time.monotonic() + 5
        with TemporaryDirectory() as directory:
            store.database = Path(directory) / 'controller.db'
            with sqlite3.connect(store.database) as conn:
                conn.execute('CREATE TABLE host_checkpoint_material_reader (operation, binding, finished, checkpoint)')
                conn.execute('CREATE TABLE host_checkpoint_preparation (operation, binding, evidence)')
                raw = json.dumps(key).encode()
                reader = dict(operation=key, node=node, material=dict(checkpoint='B', manifest=[1]*32))
                conn.execute('INSERT INTO host_checkpoint_material_reader VALUES (?,?,?,?)',
                             (raw, json.dumps(reader).encode(), 1, 'B'))
                work = [dict(reader=reader, candidate_plans=[[2]*32])]
                conn.execute('INSERT INTO host_checkpoint_preparation VALUES (?,?,?)',
                             (raw, json.dumps(work).encode(), bytes([3]*32)))
            meta = store.database.stat()
            store.identity = meta.st_dev, meta.st_ino
            self.assertEqual(store.read_work('B', '01'*32, key, 1)['completed'], 1)
            with self.assertRaisesRegex(ValueError, 'different node'):
                store.read_work('B', '04'*32, key, 1)
            self.assertEqual(store.read_work('B', '01'*32, dict(key, sequence=4), 0)['readers'], 0)
