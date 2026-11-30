"""Cover the sealed image's single static unit and exact original worker binding."""
import hashlib
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

from _gate_a_guest_assets import FILES, WORKER, verify_assets


class GateAGuestAssetsTests(unittest.TestCase):
    def test_only_the_isolated_donor_can_supply_the_original_worker(self):
        receipt = dict(workspace_profile_installed=True, isolated_gate_a=True,
            binding=dict(template_id='workcheckpoint', revision='gate-a-v1', owner=1),
            native_hot_fanout={'template': {'checkpoint_id': 'workspace-start'}})
        files = {name: dict(bytes=4, sha256='1' * 64) for name in FILES}
        worker = WORKER.read_bytes()
        path = '/usr/lib/sandproof-checkpoint/gate-a-worker.py'
        files[path] = dict(bytes=len(worker), sha256=hashlib.sha256(worker).hexdigest())
        manifest = dict(schema=1, files=files)
        verify_assets(receipt, manifest)
        with self.assertRaisesRegex(ValueError, 'isolated Gate A'):
            verify_assets(dict(receipt, isolated_gate_a=False), manifest)
        files[path]['sha256'] = 'f' * 64
        with self.assertRaisesRegex(ValueError, 'original bundled workload'):
            verify_assets(receipt, manifest)
