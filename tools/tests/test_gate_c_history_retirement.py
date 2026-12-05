"""Deterministic component checks for the ordinary Gate C history modes."""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests/system'))

import _gate_c_history_retirement as history


class HistoryRetirementTests(unittest.TestCase):
    def fixture(self, mode, *, revive=False):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        client, routes, store = Mock(), Mock(), Mock()
        before = dict(phase='unloaded', operation=dict(sequence=4))
        running = dict(phase='running', operation=dict(sequence=6))
        client.query.return_value = before
        client.sequence = 4
        client.owner_key = 'fixture-key'
        victim_cp = dict(checkpoint='victim', checkpoint_expires_at_ms=2000)
        survivor = dict(checkpoint='survivor')
        key = dict(sequence=3)
        delete_key = dict(sequence=5)
        retire_cutoff = (dict(kind='deleted', operation=delete_key) if mode == 'delete-history'
                         else dict(kind='expired', at_ms=2000))
        permit = dict(saving_operation=key, host={'host': 'fixture'}, checkpoint='victim',
                      manifest=[9]*32, adoption=[8]*32, cutoff=retire_cutoff)
        victim = dict(save=key, checkpoint=victim_cp, manifest='09'*32, adoption=[8]*32,
                      bytes=4096, host=permit['host'], material_path=str(root/'removed'))
        deletion = (dict(operation=delete_key, request=dict(sequence=5, action=dict(kind='delete', checkpoint='victim')))
                    if mode == 'delete-history' else None)
        status = dict(permit=permit, released_bytes=4096, evidence=[1]*32)
        store.matching.return_value = [dict(retirement=status, deletion=deletion)]
        store.last_read = {'sha256': '1'*64}
        conn = self.enterContext(closing(sqlite3.connect(':memory:')))
        conn.execute('CREATE TABLE host_checkpoint_material_retirement(checkpoint, binding, removed)')
        conn.execute('INSERT INTO host_checkpoint_material_retirement VALUES(?, ?, 1)',
                     ('victim', json.dumps(permit).encode()))
        store.host.side_effect = lambda observe: observe(conn)
        store.center.return_value = dict(matching=0)
        store.read_work.return_value = dict(readers=0, plans=[])
        routes.request.side_effect = lambda sequence, action: dict(sequence=sequence, action=action)
        routes.key.side_effect = lambda request: dict(sequence=request['sequence'])
        routes.submit.side_effect = lambda request: dict(operation=routes.key(request))
        routes.wait.return_value = dict(operation=delete_key, outcome=dict(
            state='ready', completion=dict(kind='deleted', checkpoint='victim')))
        client.read_json.side_effect = lambda _method, path, **_: (victim_cp if path.endswith('victim') else survivor)
        client.call.side_effect = lambda verb, _path, **_: (202 if revive and verb == 'POST' else 404, {})
        saved = SimpleNamespace(client=client, routes=routes, store=store, checkpoint=survivor)
        return SimpleNamespace(root=root), saved, victim, before, running, status

    def test_delete_and_expiry_use_original_cutoffs_and_do_not_revive(self):
        for mode in history.HISTORY_MODES:
            with self.subTest(mode=mode):
                runtime, saved, victim, before, running, status = self.fixture(mode)
                with patch.object(history.time, 'time_ns', return_value=1_000_000_000):
                    retired = history.retire_while_unloaded(runtime, saved, victim, mode, before)
                self.assertEqual(retired['retirement'], status)
                self.assertEqual(saved.routes.submit.call_count, int(mode == 'delete-history'))
                with patch.object(history, 'original_running', return_value=running):
                    after = history.confirm_after_resume(runtime, saved, victim, retired)
                self.assertEqual(after['status'], 404)
                self.assertEqual(after['survivor'], saved.checkpoint)
                self.assertEqual(saved.routes.submit.call_count, 2 * int(mode == 'delete-history'))

    def test_expiry_already_past_at_unloaded_boundary_is_rejected(self):
        runtime, saved, victim, before, _, _ = self.fixture('expire-history')
        with patch.object(history.time, 'time_ns', return_value=2_001_000_000):
            with self.assertRaisesRegex(ValueError, 'expiry preceded'):
                history.retire_while_unloaded(runtime, saved, victim, 'expire-history', before)
        saved.routes.submit.assert_not_called()

    def test_post_resume_victim_fork_acceptance_fails_before_success_receipt(self):
        runtime, saved, victim, before, running, _ = self.fixture('delete-history', revive=True)
        retired = history.retire_while_unloaded(runtime, saved, victim, 'delete-history', before)
        with patch.object(history, 'original_running', return_value=running):
            with self.assertRaisesRegex(ValueError, 'restored public Fork authority'):
                history.confirm_after_resume(runtime, saved, victim, retired)
        self.assertFalse((runtime.root/'gate-c-history-after-resume.json').exists())

    def test_sqlite_rejects_mismatched_or_pending_retirement(self):
        with sqlite3.connect(':memory:') as conn:
            conn.execute('CREATE TABLE host_checkpoint_material_retirement(checkpoint, binding, removed)')
            permit = dict(checkpoint='victim')
            raw = json.dumps(permit).encode()
            conn.execute('INSERT INTO host_checkpoint_material_retirement VALUES(?, ?, 0)', ('victim', raw))
            with self.assertRaisesRegex(ValueError, 'SQLite'):
                history.check_retirement(conn, 'victim', permit)
            conn.execute('UPDATE host_checkpoint_material_retirement SET removed=1')
            with self.assertRaisesRegex(ValueError, 'SQLite'):
                history.check_retirement(conn, 'victim', dict(checkpoint='survivor'))
            self.assertEqual(history.check_retirement(conn, 'victim', permit), hashlib.sha256(raw).hexdigest())
