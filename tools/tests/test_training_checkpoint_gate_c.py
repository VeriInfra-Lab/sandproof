"""Gate C uses explicit mode selection and rejects the B-only donor."""
import hashlib
import json
import sqlite3
import tempfile
from pathlib import Path
import sys
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests/system"))

from _gate_a_guest_assets import verify_assets
from _gate_a_save_config import validate_gate_selection
from _hot_fanout_config import WHOLE_ROOT_B_ONLY_V7_REVISION, WHOLE_ROOT_GATE_C_REVISION
from lifecycle_unload_scenario import PublicUnloadScenario
import training_checkpoint_gate_c as gate_c
import training_checkpoint_gate_c_verify as gate_c_verify


class WholeRootGateCSelectionTests(unittest.TestCase):
    def test_c_requires_its_exact_independent_revision(self):
        for revision, accepted in ((WHOLE_ROOT_GATE_C_REVISION, True),
                                   ("stable-memcg-gate-c-v1", False),
                                   (WHOLE_ROOT_B_ONLY_V7_REVISION, False),
                                   ("stable-memcg-capture-diag-v6", False)):
            with self.subTest(revision=revision):
                take = dict(gate_b=False, cold_fork=False, live_restore=False,
                            revision=revision, gate_c=True)
                if accepted:
                    validate_gate_selection(**take)
                else:
                    with self.assertRaisesRegex(ValueError, "dedicated"):
                        validate_gate_selection(**take)

    def test_no_ordinary_gate_accepts_c_media_and_no_b_mode_can_enable_c(self):
        for mode in (dict(gate_b=False, cold_fork=False, live_restore=False),
                     dict(gate_b=True, cold_fork=True, live_restore=False),
                     dict(gate_b=True, cold_fork=False, live_restore=True)):
            with self.subTest(mode=mode), self.assertRaisesRegex(ValueError, "explicit Gate C"):
                validate_gate_selection(**mode, revision=WHOLE_ROOT_GATE_C_REVISION)
        with self.assertRaisesRegex(ValueError, "dedicated"):
            validate_gate_selection(gate_b=True, cold_fork=True, live_restore=False,
                                    revision=WHOLE_ROOT_GATE_C_REVISION, gate_c=True)
        validate_gate_selection(gate_b=True, cold_fork=True, live_restore=False,
                                revision=WHOLE_ROOT_B_ONLY_V7_REVISION)

    def test_forged_c_flag_cannot_register_relabelled_b_donor(self):
        root = Path(__file__).resolve().with_name("fixtures")
        receipt = json.loads((root / "gate-b-memcg-receipt.json").read_bytes())
        tools = json.loads((root / "gate-b-memcg-tools.json").read_bytes())
        receipt["binding"]["revision"] = WHOLE_ROOT_GATE_C_REVISION
        receipt["isolated_whole_vm"] = True
        with self.assertRaisesRegex(
            ValueError, "exact isolated Gate C donor and protected registration assets required",
        ):
            verify_assets(receipt, tools, gate_c=True)
        with self.assertRaisesRegex(ValueError, "Gate C media cannot substitute"):
            verify_assets(receipt, tools, gate_b=True)

    def test_resumed_stock_connect_records_renewed_version_before_destroy(self):
        client = PublicUnloadScenario("http://127.0.0.1:1234", "owner", "foreign", "deployment",
                                      time.monotonic() + 10)
        client.session, client.window, client.sequence = "sandbox-1", 1, 5
        resumed = dict(session=client.session, key=client.key(5), accepted_version=4)
        client.current_acceptance = resumed
        last_sdk_key = dict(client.key(2), window=2)
        parent = SimpleNamespace(_envd_access_token="successor")
        view = dict(session=client.session, operation=dict(client.key(5), window=2),
                    current_version=5, phase="running", unload_outcome=None, create_refusal=None)
        for key, known in (
            (last_sdk_key, last_sdk_key),
            (dict(last_sdk_key, sequence=1), last_sdk_key),
            (view["operation"], dict(last_sdk_key, owner="foreign")),
            (view["operation"], dict(last_sdk_key, window=1)),
        ):
            with (self.subTest(key=key, known=known),
                  patch.object(gate_c, "connect", return_value=parent),
                  patch.object(client, "query", return_value=dict(view, operation=key)),
                  self.assertRaisesRegex(ValueError, "unexpected original checkpoint lifecycle change")):
                gate_c.connect_resumed_parent(client, "captured", known)
            self.assertEqual(client.current_acceptance, resumed)
        with patch.object(gate_c, "connect", return_value=parent) as connect, \
                patch.object(client, "query", return_value=view) as query:
            self.assertEqual(gate_c.connect_resumed_parent(client, "captured", last_sdk_key),
                             (parent, dict(operation=view["operation"], current_version=5)))
            connect.assert_called_once_with(client, client.session)
            query.assert_called_once_with()
        self.assertEqual(client.current_acceptance["accepted_version"], 5)
        self.assertEqual(client.current_acceptance["key"], view["operation"])
        self.assertEqual(client.sequence, 5)

    def test_redis_renew_ack_requires_original_session_and_sdk_window_order(self):
        key = dict(deployment="deployment", owner="1", window=1, sequence=5)
        session = "sandbox-1"
        resume = dict(key=key, session=session)
        prior = dict(session=session, key=dict(key, window=2, sequence=2), accepted_version=2)
        sdk = dict(operation=dict(key, window=2), current_version=5)

        def row(operation_key, accepted_version, operation):
            return dict(running={"end_at_ms": 1_200}, intent=dict(accepted_version=accepted_version,
                request=dict(binding=dict(key=operation_key, session=session,
                                          expected=dict(state="version", version=accepted_version - 1)),
                             operation=operation)))

        original = row(key, 4, dict(kind="resume", target_incarnation=2))
        renew = row(sdk["operation"], 5, dict(kind="renew", extend_only=True, incarnation=2, end_at_ms=1_000))
        authority = {"sha256": "a"*64}
        operations = [original, renew]
        stores = SimpleNamespace(last_read=authority, authority=lambda: dict(center=dict(sandboxes=[
            dict(operations=operations)])))
        ack = gate_c.sdk_resume_ack(stores, resume, 4, sdk)
        self.assertEqual(ack, dict(resume=original, renew=renew, authority=authority))
        gate_c.verify_sdk_resume_ack(sdk, resume, 4, prior, ack)

        for invalid in (dict(key, window=2, sequence=2),
                        dict(key, window=2, owner="2"), dict(key, sequence=6)):
            with self.subTest(key=invalid), self.assertRaisesRegex(ValueError, "next original renewal"):
                gate_c.verify_sdk_resume_ack(dict(sdk, operation=invalid), resume, 4, prior, ack)
        with self.assertRaisesRegex(ValueError, "invalid original operation key"):
            gate_c.verify_sdk_resume_ack(dict(sdk, operation=dict(key, window=2, sequence=0)),
                                         resume, 4, prior, ack)
        with self.assertRaisesRegex(ValueError, "next original renewal"):
            gate_c.verify_sdk_resume_ack(dict(sdk, current_version=6), resume, 4, prior, ack)
        with patch.dict(ack["renew"], {"running": None}), self.assertRaisesRegex(ValueError, "running acknowledgement"):
            gate_c.verify_sdk_resume_ack(sdk, resume, 4, prior, ack)
        binding = renew["intent"]["request"]["binding"]
        with patch.dict(binding, {"session": "sibling"}), self.assertRaisesRegex(ValueError, "original operation key"):
            gate_c.verify_sdk_resume_ack(sdk, resume, 4, prior, ack)
        command = renew["intent"]["request"]["operation"]
        with patch.dict(command, {"incarnation": 1}), self.assertRaisesRegex(ValueError, "resumed execution"):
            gate_c.verify_sdk_resume_ack(sdk, resume, 4, prior, ack)
        operations.append(row(dict(key, window=2, sequence=7), 6, dict(kind="renew")))
        with self.assertRaisesRegex(ValueError, "final running operation"):
            gate_c.sdk_resume_ack(stores, resume, 4, sdk)
        gate_c.verify_sdk_resume_ack(dict(operation=key, current_version=4), resume, 4, prior, None)

    def test_idle_archive_requires_new_b_and_original_finished_reader(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            material, reader_binding = b"sealed new volume", b"original reader binding"
            child_rows = [dict(bytes=len(material), sha256=list(hashlib.sha256(material).digest()))]
            plan = json.dumps(dict(files=child_rows))
            manifest = hashlib.sha256(plan.encode()).hexdigest()
            execution = dict(session="sandbox-1", incarnation=2)
            unload, resume, save, fork = (dict(sequence=seq) for seq in range(1, 5))
            worker = dict(pid=7, start_ticks=42, counter=21, offset=21, file="twenty", nonce="c"*64)
            child_worker = dict(worker, start_ticks=60)
            reader = dict(completed=1, reader_binding_sha256=hashlib.sha256(reader_binding).hexdigest())
            checkpoint = "new-b"
            branch = "new-member"
            save_request = dict(action=dict(expected=dict(execution=execution)))
            fork_request = dict(action=dict(kind="fork", count=1, source=dict(kind="checkpoint",
                                                                              checkpoint=checkpoint)))
            recovery = dict(unload=dict(key=unload), resume=dict(key=resume, session=execution["session"]),
                            unloaded_branch_operations=0, parent=dict(after=worker, defaults={}, system={},
                                                                       home="home"))
            recovery["new_branch"] = dict(
                save=save, fork=fork, manifest=manifest, checkpoint=checkpoint, execution=execution,
                reader=reader, closed=True, settlement=dict(historical_executions=0), branch=branch,
                before=child_worker, after=dict(child_worker, counter=22, offset=22),
                defaults={}, system={}, home="home")
            adoption = dict(operation=save, checkpoint=checkpoint, manifest_sha256=manifest,
                            manifest_utf8=plan, plan=json.loads(plan))
            summary = dict(host_adoption=dict(checkpoint="old-b", manifest_sha256="b"*64))
            save_result = dict(operation=save, outcome=dict(state="ready", completion=dict(kind="saved",
                checkpoint=dict(captured=execution, checkpoint=checkpoint))))
            fork_result = dict(outcome=dict(completion=dict(kind="forked",
                branches=[dict(execution=dict(execution, target=dict(branch=branch)))])))
            for name, document in (
                ("gate-c-idle-unloaded.json", dict(unload=unload, branch_operations=0, authority=dict(sha256="d"*64))),
                ("gate-c-new-saved-b.json", dict(result=save_result, adoption=adoption, parent=worker,
                                                request=save_request)),
                ("gate-c-new-fork-ready.json", dict(operation=fork, reader=reader, result=fork_result)),
                ("gate-c-new-save-intent.json", dict(operation=save, request=save_request)),
                ("gate-c-new-fork-intent.json", dict(operation=fork, request=fork_request)),
            ):
                (root/name).write_text(json.dumps(document))
            adopted = root/"checkpoint-materials"/("adopted-"+manifest)
            adopted.mkdir(parents=True)
            (adopted/"0").write_bytes(material)
            (root/"db").mkdir()
            with sqlite3.connect(root/"db/controller.db") as connection:
                connection.execute("CREATE TABLE host_checkpoint_material(checkpoint,operation,plan,digest,phase)")
                connection.execute("CREATE TABLE host_checkpoint_material_reader(checkpoint,binding,finished)")
                connection.execute("INSERT INTO host_checkpoint_material VALUES(?,?,?,?,?)",
                                   (checkpoint, json.dumps(save), plan.encode(), bytes.fromhex(manifest), 2))
                connection.execute("INSERT INTO host_checkpoint_material_reader VALUES(?,?,?)",
                                   (checkpoint, reader_binding, 1))
                connection.commit()
                with patch.object(gate_c_verify, "private_path", side_effect=lambda path, **_: path), \
                        patch.object(gate_c_verify, "checked_file", return_value=child_rows[0]):
                    self.assertEqual(len(gate_c_verify.verify_idle_new_branch(root, recovery, summary)), 5)
                    child_after = recovery["new_branch"]["after"]
                    for altered in (dict(start_ticks=61), dict(pid=8), dict(nonce="e"*64),
                                    dict(counter=21), dict(offset=20), dict(file="twelve")):
                        with self.subTest(altered=altered):
                            recovery["new_branch"]["after"] = dict(child_after, **altered)
                            with self.assertRaises(ValueError):
                                gate_c_verify.verify_idle_new_branch(root, recovery, summary)
                    recovery["new_branch"]["after"] = child_after
                    for changed_identity in (dict(pid=8), dict(nonce="e"*64)):
                        with self.subTest(changed_identity=changed_identity):
                            recovery["new_branch"]["before"] = dict(child_worker, **changed_identity)
                            recovery["new_branch"]["after"] = dict(child_after, **changed_identity)
                            with self.assertRaisesRegex(ValueError, "preserve the resumed parent"):
                                gate_c_verify.verify_idle_new_branch(root, recovery, summary)
                    recovery["new_branch"].update(before=child_worker, after=child_after)
                    recovery["parent"]["after"] = dict(worker, start_ticks=43)
                    with self.assertRaisesRegex(ValueError, "preserve the resumed parent"):
                        gate_c_verify.verify_idle_new_branch(root, recovery, summary)
                    recovery["parent"]["after"] = worker
                    with self.assertRaisesRegex(ValueError, "new Save/Fork"):
                        gate_c_verify.verify_idle_new_branch(root, recovery, dict(host_adoption=adoption))
                    connection.execute("UPDATE host_checkpoint_material_reader SET finished=0")
                    connection.commit()
                    with self.assertRaisesRegex(ValueError, "settled reader"):
                        gate_c_verify.verify_idle_new_branch(root, recovery, summary)


class InflightUploadReceiptTests(unittest.TestCase):
    def test_original_relay_and_sdk_terminal_bind_the_new_generation(self):
        from copy import deepcopy

        from _gate_c_inflight_upload import PREFIX_BYTES, verify_upload

        old = dict(generation=1, vm='original-vm')
        new = dict(generation=2, vm='restored-vm')
        receipt = dict(path='/tmp/gate-c-inflight-' + 'a' * 32,
                       route=dict(context=dict(vm=old['vm']), control=False, branch_port=31000,
                                  process=dict(pid=731, start_time_ticks=151)),
                       observed_prefix_bytes=4096, captured_prefix_bytes=8192,
                       old_sdk_error='WriteError', original_relay_exited_while_unloaded=True,
                       old_sdk_terminal_before_resume=True, tail_release='after-relay-exit-before-resume',
                       sdk_tail_bytes=4096, fresh_write_unchanged=True,
                       sibling_absent=True)
        verify_upload(receipt, old, new)
        verify_upload(dict(receipt, tail_release='not-released', sdk_tail_bytes=0), old, new)
        verify_upload(dict(receipt, sdk_tail_bytes=0), old, new)
        for field, value in (
            ('old_sdk_terminal_before_resume', False),
            ('tail_release', 'not-released'),
            ('sdk_tail_bytes', -1),
            ('fresh_write_unchanged', False),
            ('sibling_absent', False),
            ('old_sdk_error', 'TimeoutError'),
            ('captured_prefix_bytes', PREFIX_BYTES + 1),
        ):
            with self.subTest(field=field):
                with self.assertRaisesRegex(ValueError, 'in-flight'):
                    verify_upload(dict(receipt, **{field: value}), old, new)
        wrong = deepcopy(receipt)
        wrong['route']['context']['vm'] = new['vm']
        with self.assertRaisesRegex(ValueError, 'in-flight'):
            verify_upload(wrong, old, new)
        with self.assertRaisesRegex(ValueError, 'in-flight'):
            verify_upload(receipt, old, dict(new, generation=old['generation']))
