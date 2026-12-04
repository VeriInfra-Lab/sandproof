"""Component checks for the independent public repeat Restore entry."""
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests' / 'system'))

from training_checkpoint_repeat_restore import capacity_plan, next_execution, run_restore
from tools import build_repeat_restore_guest as build
from tools.hot_fanout.repeat_restore_qualification import second_branch_prepare


def expectation(generation):
    return dict(version=8 + generation,
                execution=dict(session='carrier', incarnation=1, generation=generation,
                               target=dict(kind='branch', branch='branch-0')))


class RepeatRestore(unittest.TestCase):
    def test_exact_generation_version_and_logical_branch(self):
        expected = expectation(2)
        accepted = expectation(3)
        view = {'outcome': {'state': 'ready', 'completion': {'kind': 'restored', 'current': accepted}}}
        self.assertEqual(next_execution(expected, view), accepted)
        for bad in (expectation(4), dict(accepted, version=12),
                    dict(accepted, execution=dict(accepted['execution'], incarnation=2))):
            view['outcome']['completion']['current'] = bad
            with self.assertRaises(ValueError):
                next_execution(expected, view)

    def test_keeps_fixed_candidate_and_charges_sibling_and_base_guest_memory(self):
        m = 1024**2
        measured = capacity_plan(256*m, 2048*m, 256*m, 768*m, 128*m)
        self.assertEqual(measured['pool_memory_bytes'], 896*m)
        for guest, sibling in ((1024*m, 256*m), (2048*m, 257*m)):
            with self.assertRaises(ValueError):
                capacity_plan(256*m, guest, sibling, 768*m, 128*m)

    def test_fault_first_round_passes_through_and_boot_archive_is_separate(self):
        target = {'kind': 'branch', 'session_id': 'carrier', 'target_id': 'branch-0', 'generation': 2}
        plan = {'kind': 'prepare', 'operation_id': 'restore', 'runtime_id': 'runtime', 'generation': 1,
                'checkpoint_id': 'saved', 'target': target, 'scope': 'training-whole-root-v1',
                'max_material_bytes': 8192, 'candidate_id': 'candidate', 'material_sha256': 'a' * 64}
        self.assertFalse(second_branch_prepare({'plan': plan}))
        self.assertTrue(second_branch_prepare({'plan': dict(plan, target=dict(target, generation=3))}))
        self.assertFalse(second_branch_prepare({'plan': dict(plan, target=dict(target, generation=4))}))
        session = dict(target, target_id='carrier', kind='session', generation=3)
        self.assertFalse(second_branch_prepare({'plan': dict(plan, target=session)}))

        def stock(path, *, entrypoint):
            with zipfile.ZipFile(path, 'w') as archive:
                archive.writestr('__main__.py', entrypoint)
                archive.writestr('original', b'unchanged')

        with tempfile.TemporaryDirectory() as directory:
            archive_path = Path(directory) / 'fault.pyz'
            build.qualification_archive(stock, archive_path, build.ANCHOR, b'exact original')
            with zipfile.ZipFile(archive_path) as archive:
                self.assertEqual(archive.read(build.QUALIFIER), b'exact original')
                self.assertEqual(archive.read('__main__.py').decode(), build.ANCHOR + build.HOOK)
                self.assertEqual(archive.read('original'), b'unchanged')
            with self.assertRaises(ValueError):
                build.qualification_archive(stock, archive_path, build.ANCHOR + 'whole_vm=True', b'no')

    def test_second_failed_route_rejects_changed_credential_before_workload(self):
        from types import SimpleNamespace
        from unittest.mock import patch

        view = {'outcome': {'state': 'failed', 'reason': 'restore_failed'}}
        routes, stores, workload = Mock(), Mock(), Mock()
        stores.read_work.return_value = {'reader_runtime_sha256': '21' * 32}
        material = {'manifest_sha256': '41' * 32,
                    'plan': {'whole_root_material': {'writer_runtime': [33] * 32}}}
        client = Mock()
        client.sdk_branch.return_value = SimpleNamespace(_envd_access_token='changed')
        original = SimpleNamespace(_envd_access_token='original')
        with (patch('training_checkpoint_repeat_restore.submit', return_value=({}, view)),
              patch('training_checkpoint_repeat_restore.failed_second', return_value={})):
            with self.assertRaisesRegex(ValueError, 'changed the original SDK credential'):
                run_restore(client, routes, stores, workload, 'branch-0', original, expectation(2),
                            {'checkpoint': 'saved'}, material, {}, {}, Path('/not-used'), 'second',
                            previous={}, fault=Mock())
        workload.observe.assert_not_called()

    def test_capacity_readback_binds_inbox_and_refuses_old_pool_or_other_media(self):
        from contextlib import closing
        from copy import deepcopy
        import hashlib
        import json
        import sqlite3
        from unittest.mock import patch
        from _training_repeat_restore_memory import trial_descriptor_digest
        from training_checkpoint_repeat_restore import exercise

        mib = 1024**2
        size = 10 * 1024**3
        binding = dict(template_id='wholecheckpoint', revision=build.NORMAL, owner=1,
                       kernel=dict(path='/protected/kernel', sha256='a' * 64, size_bytes=1234),
                       rootfs=dict(path='/protected/rootfs.ext4', sha256='b' * 64, size_bytes=size),
                       resources=dict(cpu_count=2, memory_mib=2048, disk_bytes=size, host_memory_bytes=3072*mib),
                       envd_version='0.9.0', startup=dict(env_vars={}, user='ubuntu', workdir='/home/ubuntu', argv=[]))
        digest = list(trial_descriptor_digest(binding))
        key = dict(deployment='trial', owner='1', window=1, sequence=1)
        node = dict(deployment_id='trial', node_id='host', node_generation=1)
        create = dict(template_revision='wholecheckpoint-' + build.NORMAL, template_digest=digest,
                      resources=dict(instances=1, cpu=2, memory_bytes=3072*mib, disk_bytes=size))
        accepted = dict(session='original', accepted_version=2, key=key)
        request = dict(binding=dict(session='original', key=key, node=node),
                       operation=dict(kind='create', create=create, target_incarnation=1))
        inbox = dict(config=dict(node=node), sessions=[
            dict(id='original', terminal=False, local=dict(sandbox=1), incarnation=1,
                 entries=[dict(intent=dict(accepted_version=2, request=request))]),
        ])
        raw = json.dumps(inbox).encode()
        profile = dict(create=accepted, node=node, material_policy=dict(scope='training-whole-root-v1', template=digest))
        workspace = dict(scope='training-whole-root-v1',
                         restore_resources=dict(candidate_memory_bytes=256*mib, pool_memory_bytes=896*mib))
        observed = dict(bytes=size, sha256='b'*64, workspace_sha256='c'*64, device=7, inode=19)
        planned = capacity_plan(256*mib, 2048*mib, 256*mib, 768*mib, 128*mib)

        with closing(sqlite3.connect(':memory:')) as conn, tempfile.TemporaryDirectory() as directory:
            conn.execute('CREATE TABLE controller_lifecycle_inbox (id,state_json,sha256,reserve_bytes)')
            conn.execute('INSERT INTO controller_lifecycle_inbox VALUES (1,?,?,?)',
                         (raw, hashlib.sha256(raw).digest(), 65536))
            stores = Mock(host=lambda read: read(conn))
            for case in ('old-pool', 'different-rootfs', 'different-descriptor', 'same'):
                with self.subTest(case=case):
                    trial = Path(directory) / case
                    trial.mkdir()
                    media = deepcopy(binding)
                    current = deepcopy(workspace)
                    sealed = dict(observed)
                    if case == 'old-pool':
                        current['restore_resources']['pool_memory_bytes'] = 512*mib
                    if case == 'different-rootfs':
                        sealed['sha256'] = 'd' * 64
                    if case == 'different-descriptor':
                        media['resources']['memory_mib'] = 1792
                    report = dict(memory=dict(planned=planned))
                    with (patch('training_checkpoint_repeat_restore.Stores', return_value=stores),
                          patch('training_checkpoint_repeat_restore.sealed_workspace', return_value=(current, sealed)),
                          patch('training_checkpoint_repeat_restore.attach', side_effect=RuntimeError('admitted')) as attach):
                        if case == 'same':
                            with self.assertRaisesRegex(RuntimeError, 'admitted'):
                                exercise(profile, {}, 'success', 0, trial, report, None,
                                         media=(media, Path('/protected/readonly')))
                            self.assertEqual(report['memory']['configured']['pool_memory_bytes'], 896*mib)
                            self.assertEqual(report['memory']['actual']['guest_pool'], {'status': 'not-observed'})
                            self.assertTrue((trial / 'repeat-restore-memory-admission.json').exists())
                        else:
                            with self.assertRaises(ValueError):
                                exercise(profile, {}, 'success', 0, trial, report, None,
                                         media=(media, Path('/protected/readonly')))
                            attach.assert_not_called()
                            self.assertFalse((trial / 'repeat-restore-memory-admission.json').exists())
