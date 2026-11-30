"""No-KVM regression for the protected Save setup and material readback."""
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

from _gate_a_save_config import LIMIT_FIELDS, validate_profile
from _hot_fanout_config import protected_checkpoint_save
import training_checkpoint_gate_a as gate


def profile(root):
    return dict(scope='training-workspace', workload='b' * 32, storage_bytes=2048,
                limits=dict.fromkeys(LIMIT_FIELDS, 4096), root=str(root),
                tool_sha256='02' * 32,
                max_checkpoints=1, max_bytes=2048, stream_timeout_ms=1000)


class GateATests(unittest.TestCase):
    def test_one_original_registration_preserves_distinct_descriptor_digests(self):
        descriptor = dict(template_id='training', revision='b', owner=1)
        center = dict(bind='127.0.0.1:1234', deployment_id='deployment',
                      templates={'templates': [descriptor]}, credentials=[{'tenant': 1}],
                      tenants=[{'tenant': '1'}], branching={'template_revisions': ['training-b']},
                      template_registrations=[dict(template_id='training', revision='training-b')])
        pin = dict(checkpoint_id='original-pin', descriptor_digest=[3] * 32)
        host = dict(native=dict(namespace='0123456789abcdef', hot_fanout=dict(template=pin)),
                    inbox=dict(node=dict(deployment_id='deployment')))
        approved = validate_profile(profile('/test/checkpoint-materials'))
        with patch('_hot_fanout_config.descriptor_digest', return_value=bytes([4] * 32)) as digest:
            with self.assertRaisesRegex(ValueError, 'fresh isolated'):
                protected_checkpoint_save(dict(center, deployment_id='foreign'), [host], approved)
            protected_checkpoint_save(center, [host], approved)
            digest.assert_called_once_with(descriptor)
        self.assertEqual(center['checkpoint_save']['isolated_validation'],
                         dict(deployment='deployment', tenant=1, descriptor_digest=[4] * 32))
        self.assertEqual(host['checkpoint_save']['isolated_validation'], center['checkpoint_save']['isolated_validation'])
        self.assertEqual(host['checkpoint_save']['local_descriptor_digest'], [3] * 32)
        self.assertEqual(host['checkpoint_save']['native_pin'], 'original-pin')
        self.assertEqual(host['checkpoint_save']['template'], [4] * 32)
        self.assertEqual(host['checkpoint_save']['tool'], [2] * 32)
        self.assertNotIn('runtime', host['checkpoint_save'])
        self.assertIs(pin['checkpoint_bootstrap'], True)
        self.assertEqual(pin['checkpoint_scope'], approved['scope'])

    def test_publication_requires_exact_adopted_sql_original_and_sealed_files(self):
        with TemporaryDirectory() as temp, sqlite3.connect(':memory:') as conn:
            root = Path(temp)
            approved = dict(profile(root), template=[1] * 32, tool=[2] * 32)
            key = dict(deployment='deployment', owner='1', window=1, sequence=2)
            execution = dict(session='session', incarnation=3, generation=1)
            request = dict(action=dict(expected=dict(execution=execution)))
            checkpoint = dict(checkpoint='B', template_revision='training-b')
            node = dict(deployment_id='deployment', node_id='runtime')
            intent = dict(operation=key, request=request, checkpoint='B', node=node,
                          scope=approved['scope'], storage_bytes=approved['storage_bytes'], **{
                              'template_revision': checkpoint['template_revision']})
            files = []
            for name, kind in (('process', 'process_image'), ('layer-00', 'file_layer')):
                data = name.encode()
                files.append(dict(name=name, kind=kind, bytes=len(data),
                                  sha256=list(hashlib.sha256(data).digest())))
            plan = dict(operation=key, accepted_request=list(json.dumps(intent).encode()),
                        checkpoint='B', source=dict(node=node, capture=2, writer='B',
                        target={'kind': 'root'}, **execution), template=approved['template'],
                        tool=approved['tool'], scope=approved['scope'],
                        template_revision='training-b', logical_parent=None, physical_parents=[], files=files)
            raw = json.dumps(plan).encode()
            digest = hashlib.sha256(raw).digest()
            directory = root / ('adopted-' + digest.hex())
            directory.mkdir(mode=0o700)
            meta = directory.stat()
            seal = dict(directory=dict(device=meta.st_dev, inode=meta.st_ino), files=[])
            observations = []
            for ordinal, item in enumerate(files):
                path = directory / str(ordinal)
                path.write_text(item['name'])
                path.chmod(0o400)
                meta = path.stat()
                mtime, mtime_ns = divmod(meta.st_mtime_ns, 10**9)
                ctime, ctime_ns = divmod(meta.st_ctime_ns, 10**9)
                seal['files'].append(dict(device=meta.st_dev, inode=meta.st_ino, len=meta.st_size,
                    mtime=mtime, mtime_ns=mtime_ns, ctime=ctime, ctime_ns=ctime_ns))
                observations.append(dict(bytes=meta.st_size, sha256=item['sha256'],
                                         device=meta.st_dev, inode=meta.st_ino))
            encoded = json.dumps(seal).encode()
            conn.execute('CREATE TABLE host_checkpoint_material (checkpoint, operation, plan, digest, reserved_bytes, seal, phase)')
            conn.execute('INSERT INTO host_checkpoint_material VALUES (?,?,?,?,?,?,?)',
                         ('B', json.dumps(key), raw, digest, sum(item['bytes'] for item in files),
                          (len(encoded).to_bytes(2, 'big') + encoded).ljust(8192, b'\0'), 2))
            with patch.object(gate, 'checked_file', side_effect=observations):
                observed = gate.adoption(conn, root, key, request, checkpoint, approved)
            self.assertEqual(observed['seal'], seal)
            with self.assertRaisesRegex(ValueError, 'original operation'):
                gate.adoption(conn, root, dict(key, sequence=4), request, checkpoint, approved)
            with patch.object(gate, 'checked_file', side_effect=[dict(observations[0], inode=0)]):
                with self.assertRaisesRegex(ValueError, 'original sealed manifest'):
                    gate.adoption(conn, root, key, request, checkpoint, approved)
            conn.execute('UPDATE host_checkpoint_material SET phase=1')
            with self.assertRaisesRegex(ValueError, 'durably adopted'):
                gate.adoption(conn, root, key, request, checkpoint, approved)
