"""Check the failed Save exit gate's receipt acceptance and refusal."""
from hashlib import sha256
import sqlite3
from pathlib import Path
import sys
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests/system"))

from _gate_a_save_exit import exit_rows, observe_host_only, terminal_disposition, wire


class SaveExitTests(unittest.TestCase):
    def test_exit_rows_need_same_released_source_without_guest_release(self):
        key = dict(deployment="d", owner="1", window=2, sequence=3)
        request = dict(action=dict(kind="checkpoint"))
        intent = dict(operation=key, request=request)
        plan = wire(dict(operation=key, checkpoint="B2", accepted_request=list(wire(intent))))
        source = dict(pid=10, start_time_ticks=20, boot_id="boot")
        slot = dict(position=0)
        dispatch = dict(intent=intent, parent=dict(session="original"))
        backing = dict(slot=slot, source=source, backing=[1] * 32)
        original = wire(key)
        with sqlite3.connect(":memory:") as db:
            db.executescript("""
                CREATE TABLE host_checkpoint_capture(operation, intent);
                CREATE TABLE host_checkpoint_material_failed(operation, checkpoint, digest, plan);
                CREATE TABLE host_checkpoint_save_exit(operation, dispatch, backing, released);
                CREATE TABLE host_checkpoint_capture_release(operation);
                CREATE TABLE host_checkpoint_material(operation, checkpoint);
            """)
            db.execute("INSERT INTO host_checkpoint_capture VALUES(?,?)", (original, wire(intent)))
            db.execute("INSERT INTO host_checkpoint_material_failed VALUES(?,?,?,?)",
                       (original, "B2", sha256(plan).digest(), plan))
            db.execute("INSERT INTO host_checkpoint_save_exit VALUES(?,?,?,0)",
                       (original, wire(dispatch), wire(backing)))
            before = exit_rows(db, key, request, source, slot, released=False)
            with self.assertRaisesRegex(ValueError, "original release phase"):
                exit_rows(db, key, request, source, slot, released=True)
            db.execute("UPDATE host_checkpoint_save_exit SET released=1")
            after = exit_rows(db, key, request, source, slot, released=True)
            self.assertEqual(after, before)
            self.assertEqual(terminal_disposition(after)["reason"], "target_ended")
            with self.assertRaisesRegex(ValueError, "original release phase"):
                exit_rows(db, key, request, dict(source, start_time_ticks=21), slot, released=True)
            db.execute("INSERT INTO host_checkpoint_capture_release VALUES(?)", (original,))
            with self.assertRaisesRegex(ValueError, "original release phase"):
                exit_rows(db, key, request, source, slot, released=True)

    def test_public_or_redis_terminal_before_exit_is_rejected(self):
        client, routes, store = Mock(), Mock(), Mock()
        key = dict(deployment="d", owner="1", window=1, sequence=3)
        original = dict(key, window=2, sequence=2)
        node = dict(deployment_id="d", node_id="host", node_generation=1)
        execution = dict(session="original", incarnation=7, generation=1,
                         target=dict(kind="original", session="original"))
        request = dict(protocol_version=1, action=dict(kind="checkpoint",
                       expected=dict(execution=execution, version=2)))
        parent = dict(protocol_version=4, center=dict(deployment="d", center="center"), node=node,
                      session="original", operation=original, accepted_version=2, incarnation=7)
        client.current_acceptance = dict(key=original, session="original", accepted_version=2)
        view = dict(operation=key, outcome=dict(state="cleaning_up"))
        row = dict(plan=dict(operation=key, request=request, lifecycle_version=2, host=node),
                   progress=dict(state="save_cleaning_up", evidence=[1] * 32,
                                 exit_anchor=dict(parent=parent)))
        claimed = dict(state="claimed", exit_anchor=dict(parent=parent))
        client.read_json.side_effect = [dict(view, outcome=dict(state="reconciling")), view]
        store.matching.side_effect = [[dict(row, progress=claimed)], [row]]
        with patch("_gate_a_save_exit.remaining", return_value=1), patch("_gate_a_save_exit.time.sleep"):
            self.assertEqual(observe_host_only(client, routes, store, request, key, 0),
                             (view, row, claimed))

        client.read_json.side_effect = store.matching.side_effect = None
        client.read_json.return_value = view
        wrong_parents = (
            dict(parent, protocol_version=1),
            dict(parent, operation=dict(original, window=1, sequence=1)),
            dict(parent, incarnation=8),
            dict(parent, node=dict(node, node_generation=2)),
            dict(parent, accepted_version=3),
        )
        invalid_anchors = [dict(parent=value) for value in wrong_parents]
        invalid_anchors.append(dict(parent=parent, destroy=None))
        invalid_progress = [dict(state="claimed")]
        invalid_progress.extend(dict(state="save_cleaning_up", exit_anchor=anchor)
                                for anchor in invalid_anchors)
        for invalid in invalid_progress:
            with self.subTest(invalid=invalid):
                store.matching.return_value = [dict(row, progress=invalid)]
                with self.assertRaisesRegex(ValueError, "original Redis Save"):
                    observe_host_only(client, routes, store, request, key, 0)

        store.matching.return_value = [dict(row, progress=dict(state="finished"))]
        with self.assertRaisesRegex(ValueError, "Redis completed"):
            observe_host_only(client, routes, store, request, key, 0)
        client.read_json.return_value = dict(operation=key, outcome=dict(state="failed", reason="target_ended"))
        with self.assertRaisesRegex(ValueError, "completed before original VM exit"):
            observe_host_only(client, routes, store, request, key, 0)
