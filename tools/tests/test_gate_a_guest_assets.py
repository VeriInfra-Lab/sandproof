"""Cover the sealed image's single static unit and exact original worker binding."""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests/system'))

from _gate_a_guest_assets import FILES, WORKER, verify_assets
from _hot_fanout_config import descriptor_digest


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

    def recycle_assets(self):
        fixtures = Path(__file__).resolve().parent / 'fixtures'
        receipt = (fixtures / 'gate-a-recycle-v2-receipt.json').read_bytes()
        tools = (fixtures / 'gate-a-recycle-v2-tools.json').read_bytes()
        self.assertEqual(hashlib.sha256(receipt).hexdigest(),
                         '1c5bd2e5eed0990650ddeac133cec3df4edec32856a98ed4034eb9584ea32b0c')
        self.assertEqual(hashlib.sha256(tools).hexdigest(),
                         'ca96fbff6250fe3d9cd0fb7f9882dd14c5ffbcd025f81a62813acfc349eefb41')
        return json.loads(receipt), json.loads(tools)

    def test_recycle_checks_the_exact_original_and_projection_registrations(self):
        receipt, tools = self.recycle_assets()
        verify_assets(receipt, tools)
        projection = deepcopy(receipt)
        root = Path('/run/sb.n1Ab/donor')
        projection['binding']['kernel']['path'] = str(root / 'kernel')
        projection['binding']['rootfs']['path'] = str(root / 'rootfs.ext4')
        with self.assertRaisesRegex(ValueError, 'descriptor digest'):
            verify_assets(projection, tools, projected_root=root)
        projection['native_hot_fanout']['template']['descriptor_digest'] = list(descriptor_digest(projection['binding']))
        verify_assets(projection, tools, projected_root=root)
        with self.assertRaisesRegex(ValueError, 'asset path differs'):
            verify_assets(projection, tools, projected_root=Path('/run/sb.Diff/donor'))
        with self.assertRaisesRegex(ValueError, 'asset path differs'):
            verify_assets(projection, tools)
        with self.assertRaisesRegex(ValueError, 'projection root'):
            verify_assets(projection, tools, projected_root=Path('/tmp/donor'))
        with self.assertRaisesRegex(ValueError, 'asset path differs'):
            verify_assets(receipt, tools, projected_root=root)
        projection['binding']['rootfs']['path'] = str(root / 'kernel')
        projection['native_hot_fanout']['template']['descriptor_digest'] = list(descriptor_digest(projection['binding']))
        with self.assertRaisesRegex(ValueError, 'asset path differs'):
            verify_assets(projection, tools, projected_root=root)

    def test_recycle_rejects_worker_tool_and_template_substitution(self):
        receipt, tools = self.recycle_assets()
        worker, health = ('/usr/lib/sandproof-checkpoint/gate-a-worker.py',
                          '/usr/lib/sandproof-checkpoint/gate-a-health')
        changed = deepcopy(tools)
        changed['files'][worker]['sha256'] = 'f' * 64
        with self.assertRaisesRegex(ValueError, 'original bundled workload'):
            verify_assets(receipt, changed)
        changed = deepcopy(tools)
        changed['files'][health]['sha256'] = 'f' * 64
        with self.assertRaisesRegex(ValueError, 'tool manifest'):
            verify_assets(receipt, changed)
        changed = deepcopy(receipt)
        changed['binding']['kernel']['sha256'] = 'e' * 64
        changed['native_hot_fanout']['template']['descriptor_digest'] = list(descriptor_digest(changed['binding']))
        with self.assertRaisesRegex(ValueError, 'recycle registration'):
            verify_assets(changed, tools)
        changed = dict(receipt, tool_sha256='b' * 64)
        with self.assertRaisesRegex(ValueError, 'recycle registration'):
            verify_assets(changed, tools)
        changed = deepcopy(receipt)
        changed['binding']['revision'] = 'gate-a-v1'
        with self.assertRaisesRegex(ValueError, 'requires its approved Gate A revision'):
            verify_assets(changed, tools)

    def test_memcg_donor_is_admitted_only_for_gate_b_with_original_registration(self):
        fixtures = Path(__file__).resolve().parent / 'fixtures'
        receipt = json.loads((fixtures / 'gate-b-memcg-receipt.json').read_bytes())
        tools = json.loads((fixtures / 'gate-b-memcg-tools.json').read_bytes())
        verify_assets(receipt, tools, gate_b=True)
        with self.assertRaisesRegex(ValueError, 'isolated Gate A'):
            verify_assets(receipt, tools)
        with self.assertRaisesRegex(ValueError, 'isolated Gate B'):
            verify_assets(*self.recycle_assets(), gate_b=True)

        root = Path('/run/sb.B1Ab/donor')
        binding = receipt['binding']
        binding['kernel']['path'] = str(root / 'kernel')
        binding['rootfs']['path'] = str(root / 'rootfs.ext4')
        receipt['native_hot_fanout']['template']['descriptor_digest'] = list(descriptor_digest(binding))
        verify_assets(receipt, tools, projected_root=root, gate_b=True)
        with self.assertRaisesRegex(ValueError, 'asset path differs'):
            verify_assets(receipt, tools, projected_root=Path('/run/sb.B2Ab/donor'), gate_b=True)
        changed = deepcopy(tools)
        changed['files']['/usr/lib/sandproof-checkpoint/runtime.zip']['sha256'] = '0' * 64
        with self.assertRaisesRegex(ValueError, 'Gate B memcg tool manifest'):
            verify_assets(receipt, changed, projected_root=root, gate_b=True)
        binding['rootfs']['sha256'] = '0' * 64
        receipt['native_hot_fanout']['template']['descriptor_digest'] = list(descriptor_digest(binding))
        with self.assertRaisesRegex(ValueError, 'Gate B memcg registration'):
            verify_assets(receipt, tools, projected_root=root, gate_b=True)
