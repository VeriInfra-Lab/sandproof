"""No-KVM checks for the public Delete scenario and its exact host hold."""
from copy import deepcopy
import hashlib
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock

ROOT = Path(__file__).resolve().parents[2]
SYSTEM = ROOT / 'tests/system'
sys.path.insert(0, str(SYSTEM))

from _gate_a_save_config import validate_delete_shared_selection
from _training_checkpoint_routes import CheckpointRoutes
from lifecycle_unload_scenario import PublicUnloadScenario
from training_checkpoint_delete_shared import reader, replay_delete, require_live_reader


KEY = dict(deployment='deployment', owner='1', window=2, sequence=4)
MATERIAL = dict(checkpoint='checkpoint-B', manifest=[1] * 32, adoption=[2] * 32)


class DeleteSharedTests(unittest.TestCase):
    def test_selection_requires_isolated_whole_root_cold_gate_b(self):
        original = dict(gate_b=True, cold_fork=True, package_inputs=('manifest', 'digest', 'source'),
                        matrix=None, fault_inputs=(None,))
        validate_delete_shared_selection(True, **original)
        for mismatch in (dict(gate_b=False), dict(cold_fork=False),
                         dict(package_inputs=('manifest', None, 'source')),
                         dict(matrix=object()), dict(fault_inputs=('fault',))):
            with self.subTest(mismatch=mismatch), self.assertRaisesRegex(ValueError, 'isolated Gate B'):
                validate_delete_shared_selection(True, **dict(original, **mismatch))
        validate_delete_shared_selection(False, **dict(original, gate_b=False, cold_fork=False))

    def test_reader_matches_exact_key_node_material_and_committed_state(self):
        with TemporaryDirectory() as tmp:
            db = Path(tmp) / 'host.sqlite'
            with sqlite3.connect(db) as writer, sqlite3.connect(db.as_uri() + '?mode=ro', uri=True) as observer:
                self.assertEqual(writer.execute('PRAGMA journal_mode=WAL').fetchone(), ('wal',))
                writer.execute('CREATE TABLE host_checkpoint_material_reader '
                               '(checkpoint TEXT, operation BLOB PRIMARY KEY, binding BLOB, finished INTEGER)')
                original = dict(operation=KEY, node='node', material=MATERIAL)
                store = SimpleNamespace(node='node', host=lambda query: query(observer))
                for wrong in (dict(operation=dict(KEY, sequence=9)), dict(node='elsewhere'),
                              dict(material=dict(MATERIAL, checkpoint='foreign'))):
                    writer.execute('DELETE FROM host_checkpoint_material_reader')
                    writer.execute('INSERT INTO host_checkpoint_material_reader VALUES (?, ?, ?, 0)',
                                   (MATERIAL['checkpoint'], json.dumps(KEY).encode(),
                                    json.dumps(dict(original, **wrong)).encode()))
                    writer.commit()
                    with self.assertRaisesRegex(ValueError, 'sole original Fork'):
                        reader(store, MATERIAL['checkpoint'], KEY)
                for stored in (original, dict(work=original, runtime=[3] * 32)):
                    binding = json.dumps(stored, separators=(',', ':')).encode()
                    writer.execute('UPDATE host_checkpoint_material_reader SET binding=?', (binding,))
                    writer.commit()
                    observed = reader(store, MATERIAL['checkpoint'], KEY)
                    require_live_reader(observed, MATERIAL)
                    self.assertEqual(observed['binding_sha256'], hashlib.sha256(binding).hexdigest())
                with self.assertRaisesRegex(ValueError, 'unfinished reader'):
                    require_live_reader(observed, dict(MATERIAL, adoption=[7] * 32))
                writer.execute('UPDATE host_checkpoint_material_reader SET finished=1')
                self.assertEqual(reader(store, MATERIAL['checkpoint'], KEY), observed)
                writer.commit()
                with self.assertRaisesRegex(ValueError, 'unfinished reader'):
                    require_live_reader(reader(store, MATERIAL['checkpoint'], KEY), MATERIAL)

    def test_delete_replay_uses_the_original_window_and_rejects_other_material(self):
        original = PublicUnloadScenario('http://127.0.0.1:1234', 'api-key', None, KEY['deployment'],
                                        time.monotonic() + 10, owner=KEY['owner'])
        routes = CheckpointRoutes(original)
        original.window = KEY['window']
        request = routes.request(KEY['sequence'], dict(kind='delete', checkpoint=MATERIAL['checkpoint']))
        unchanged = deepcopy(request)
        original.window = 9
        view = dict(operation=KEY, outcome=dict(state='ready',
                    completion=dict(kind='deleted', checkpoint=MATERIAL['checkpoint'])))
        original.read_json = Mock(side_effect=[dict(operation=KEY), view, view])
        original.call = Mock(return_value=(409, b''))
        replay_delete(routes, original, request, view)
        self.assertEqual(request, unchanged)
        self.assertEqual([call.args for call in original.read_json.call_args_list], [
            ('POST', routes.path(request)), ('GET', '/sandproof/lifecycle/operations/2/4'),
            ('GET', '/sandproof/lifecycle/operations/2/4')])
        changed = dict(request, action=dict(kind='delete', checkpoint='checkpoint-B-other'))
        original.call.assert_called_once_with('POST', routes.path(request), key=original.owner_key, body=changed)


@unittest.skipUnless(sys.platform == 'linux' and hasattr(os, 'pidfd_open')
                     and hasattr(signal, 'pidfd_send_signal'), 'requires Linux PIDFD')
class HostHoldTests(unittest.TestCase):
    def test_driver_exit_resumes_the_exact_process(self):
        self.check_driver_release(abrupt=True)

    def test_explicit_release_resumes_the_exact_process(self):
        self.check_driver_release(abrupt=False)

    def check_driver_release(self, *, abrupt):
        with TemporaryDirectory() as tmp:
            output = Path(tmp).resolve() / 'gate-b-delete-shared'
            output.mkdir(mode=0o700)
            host = subprocess.Popen(['/bin/sleep', '30'])
            try:
                proc = Path('/proc') / str(host.pid)
                exe = (proc / 'exe').stat()
                role = dict(pid=host.pid, start_time_ticks=int(
                    (proc / 'stat').read_text().rsplit(')', 1)[1].split()[19]),
                    uid=os.getuid(), gid=os.getgid(), executable=dict(device=exe.st_dev, inode=exe.st_ino))
                code = """
import json, os, sys, time
from pathlib import Path
from types import SimpleNamespace
sys.path[:0] = sys.argv[1:3]
from _checkpoint_reader_hold import hold_original_host, process_state
role = json.loads(sys.argv[4])
client = SimpleNamespace(deadline=time.monotonic() + 5)
store = SimpleNamespace(deadline=client.deadline)
processes = SimpleNamespace(observe=lambda: {'host-0': role})
with hold_original_host(processes, role, client, store, Path(sys.argv[3]),
                        operation={'key': 'test'}, reader={'test': True}):
    assert process_state(role) == 'T'
    if sys.argv[5] == 'abrupt':
        os._exit(0)
"""
                subprocess.run([sys.executable, '-B', '-c', code, str(ROOT), str(SYSTEM),
                                str(output), json.dumps(role), 'abrupt' if abrupt else 'normal'],
                               check=True, timeout=12)
                terminal = output / 'host-hold-terminal.json'
                deadline = time.monotonic() + 5
                while not terminal.is_file() and time.monotonic() < deadline:
                    time.sleep(.01)
                result = json.loads(terminal.read_text())
                self.assertEqual(result['reason'], 'driver-disconnected' if abrupt else 'released')
                self.assertTrue(result['resumed'])
                self.assertEqual(result['host']['pid'], host.pid)
                self.assertIsNone(host.poll())
            finally:
                if host.poll() is None:
                    host.send_signal(signal.SIGCONT)
                    host.terminate()
                    host.wait(timeout=5)
