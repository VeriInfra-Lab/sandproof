"""The production adoption witness and Redis disposition have distinct shapes."""
from copy import deepcopy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests/system'))

from training_checkpoint_carrier_trial import deletion_permit


class CarrierRetirement(unittest.TestCase):
    def test_permit_uses_original_redis_adoption_and_manifest_digest(self):
        save = dict(deployment='test', owner='1', window=1, sequence=2)
        delete = dict(save, sequence=9)
        node = dict(deployment_id='test', node_id='host-runtime', node_generation=1)
        manifest = [11] * 32
        adopted = dict(operation=save, checkpoint='cp', manifest_sha256=bytes(manifest).hex(), adopted_bytes=20,
                       plan=dict(operation=save, checkpoint='cp', source=dict(node=node)))
        disposition = dict(kind='adopted', manifest=manifest, adoption=[9]*32, reserved_bytes=20)
        bundle = dict(adoption=adopted, redis=dict(record=dict(plan=dict(operation=save, host=node),
                      progress=dict(state='finished', disposition=disposition))))
        self.assertEqual(deletion_permit(bundle, delete), dict(saving_operation=save, host=node,
            checkpoint='cp', manifest=manifest, adoption=[9]*32, cutoff=dict(kind='deleted', operation=delete)))
        wrong = deepcopy(bundle)
        wrong['redis']['record']['progress']['disposition']['manifest'][0] ^= 1
        with self.assertRaisesRegex(ValueError, 'does not bind'):
            deletion_permit(wrong, delete)
        with self.assertRaisesRegex(ValueError, 'original owner'):
            deletion_permit(bundle, dict(delete, owner='2'))
