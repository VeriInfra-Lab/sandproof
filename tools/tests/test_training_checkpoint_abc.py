"""No-KVM checks for standard whole-root A/B/C evidence and scope."""
import hashlib
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests/system'))

from _gate_a_save_config import WHOLE_ROOT_SCOPE, abc_material_budget
from training_checkpoint_abc import (
    original_archive, retirement_digest, retirement_permit, verify_redis_retirement,
)


class StandardArchiveTests(unittest.TestCase):
    def setUp(self):
        self.key = dict(deployment='deployment', owner='owner', window=1, sequence=2)
        self.node = dict(deployment_id='deployment', node_id='host', node_generation=1)
        self.plan = dict(scope=WHOLE_ROOT_SCOPE, logical_parent=None, physical_parents=[],
                         source=dict(node=self.node),
                         files=[dict(kind='process_image'), dict(kind='file_layer')])
        self.disposition = dict(physical_parents=[], manifest=[1]*32, adoption=[2]*32)
        self.saved = SimpleNamespace(key=self.key, store=SimpleNamespace(node=self.node), bundle=dict(
            adoption=dict(plan=self.plan, manifest_sha256='01'*32, checkpoint='checkpoint-a'),
            redis=dict(record=dict(progress=dict(disposition=self.disposition))),
            source=dict(execution=dict(session='session-a'), home_content='abc-a-original')))

    def test_budget_holds_three_complete_archives_only_in_ordinary_gate_b(self):
        flags = dict(gate_b=True, cold_fork=True, matrix=False, fault=False)
        self.assertEqual(abc_material_budget(None, WHOLE_ROOT_SCOPE, 100, 200, **flags), 200)
        for mode in ('delete', 'expiry'):
            with self.subTest(mode=mode):
                self.assertEqual(abc_material_budget(mode, WHOLE_ROOT_SCOPE, 100, 200, **flags), 300)
        for bad in (dict(gate_b=False), dict(cold_fork=False), dict(matrix=True), dict(fault=True),
                    dict(other_slice=True)):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                abc_material_budget('expiry', WHOLE_ROOT_SCOPE, 100, 200, **(flags | bad))
        with self.assertRaises(ValueError):
            abc_material_budget('delete', 'training-workspace', 100, 200, **flags)

    def test_archive_reports_original_parents_and_rejects_claimed_shared_layer(self):
        archive = original_archive(self.saved)
        self.assertIsNone(archive['logical_parent'])
        self.assertEqual(archive['physical_parents'], [])
        self.assertEqual(archive['adoption'], '02'*32)
        for row, field, value in ((self.plan, 'logical_parent', 'previous'),
                                  (self.plan, 'physical_parents', ['parent-layer']),
                                  (self.disposition, 'physical_parents', ['wrong-redis-layer'])):
            original = row[field]
            row[field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                original_archive(self.saved)
            row[field] = original

    def test_expiry_and_delete_remain_distinct_and_receipts_bind_original_host_bytes(self):
        expiry = retirement_permit(self.saved, dict(kind='expired', at_ms=500))
        key = dict(self.key, sequence=8)
        deletion = retirement_permit(self.saved, dict(kind='deleted', operation=key))
        request = dict(sequence=8, action=dict(kind='delete', checkpoint='checkpoint-a'))
        bound = b'{"checkpoint":"checkpoint-a","manifest":[1],"adoption":[2]}'
        expected = hashlib.sha256(
            b'{"retirement":{"checkpoint":"checkpoint-a","manifest":[1],"adoption":[2]},"released_bytes":37}'
        ).digest()
        self.assertEqual(retirement_digest(bound, 37), expected)
        self.assertNotEqual(retirement_digest(bound, 38), expected)

        result = dict(permit=expiry, evidence=list(expected), released_bytes=37)
        self.assertIsNone(verify_redis_retirement(dict(retirement=dict(permit=expiry)), expiry, None, 37))
        self.assertEqual(verify_redis_retirement(dict(retirement=result), expiry, None, 37), result)
        deleted = dict(retirement=dict(result, permit=deletion), deletion=dict(operation=key, request=request))
        self.assertEqual(verify_redis_retirement(deleted, deletion, request, 37), deleted['retirement'])
        with self.assertRaises(ValueError):
            verify_redis_retirement(deleted, expiry, None, 37)
        with self.assertRaises(ValueError):
            verify_redis_retirement(deleted, deletion, request, 38)
