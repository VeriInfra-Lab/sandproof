"""Validate approved isolated Gate A images and the exact original worker."""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import re

from _hot_fanout_config import descriptor_digest

WORKLOAD = 'b' * 32
WORKER = Path(__file__).with_name('_training_checkpoint_worker.py')
FILES = {
    '/etc/sandproof-checkpoint/workspace.json',
    '/etc/systemd/system/sandproof-checkpoint-worker.service',
    '/usr/lib/sandproof-checkpoint/gate-a-health',
    '/usr/lib/sandproof-checkpoint/gate-a-worker.py',
    '/opt/sandproof-hot-fanout/checkpoint.pyz',
}


RECYCLE_REVISION = 'gate-a-recycle-v2'
RECYCLE_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/9c57fc06e1804acab319b42b0b936ac1/product')
RECYCLE_RECEIPT = 'cc450ff53b625a1663c1f426726eea427dccd052ed52ef3d6c7729cc59b18a65'
RECYCLE_TOOLS = '2430ce708ad506e32c716aafbc00f10a10faf3abd4a048ad6c16a8755d192396'


def canonical_sha256(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def verify_recycle(receipt, manifest, projected_root):
    root = RECYCLE_SOURCE
    if projected_root is not None:
        root = Path(projected_root)
        if re.fullmatch(r'/run/sb\.[A-Za-z0-9]{4}/donor', str(root)) is None:
            raise ValueError('invalid private Gate A donor projection root')
    binding = receipt['binding']
    assets = {'kernel': 'kernel', 'rootfs': 'rootfs.ext4'}
    if any(binding[role]['path'] != str(root / name) for role, name in assets.items()):
        raise ValueError('sealed Gate A donor asset path differs')
    if receipt['native_hot_fanout']['template']['descriptor_digest'] != list(descriptor_digest(binding)):
        raise ValueError('sealed Gate A descriptor digest differs')
    # Projection changes exactly the two artifact paths and their derived descriptor.
    original = deepcopy(receipt)
    for role, name in assets.items():
        original['binding'][role]['path'] = str(RECYCLE_SOURCE / name)
    original['native_hot_fanout']['template']['descriptor_digest'] = list(descriptor_digest(original['binding']))
    if canonical_sha256(original) != RECYCLE_RECEIPT:
        raise ValueError('sealed Gate A recycle registration differs')
    if canonical_sha256(manifest) != RECYCLE_TOOLS:
        raise ValueError('sealed Gate A recycle tool manifest differs')


def verify_assets(receipt, manifest, *, projected_root=None):
    entries = manifest.get('files')
    pin = receipt['native_hot_fanout']['template']
    binding = receipt['binding']
    if (receipt.get('workspace_profile_installed') is not True or receipt.get('isolated_gate_a') is not True
            or binding['template_id'] != 'workcheckpoint' or binding['owner'] != 1
            or binding['revision'] not in ('gate-a-v1', RECYCLE_REVISION)
            or pin['checkpoint_id'] != 'workspace-start' or manifest.get('schema') != 1
            or type(entries) is not dict or not FILES <= set(entries)):
        raise ValueError('exact isolated Gate A donor and protected registration assets required')
    for name in FILES:
        item = entries[name]
        if (type(item) is not dict or set(item) != {'bytes', 'sha256'}
                or type(item['bytes']) is not int or not 0 < item['bytes'] <= 4 * 1024**2
                or type(item['sha256']) is not str or not re.fullmatch('[0-9a-f]{64}', item['sha256'])):
            raise ValueError('invalid isolated guest asset inventory')
    worker = WORKER.read_bytes()
    if entries['/usr/lib/sandproof-checkpoint/gate-a-worker.py'] != {
            'bytes': len(worker), 'sha256': hashlib.sha256(worker).hexdigest()}:
        raise ValueError('sealed image worker differs from the original bundled workload')
    if binding['revision'] == RECYCLE_REVISION:
        verify_recycle(receipt, manifest, projected_root)
    elif canonical_sha256(manifest) == RECYCLE_TOOLS:
        raise ValueError('recycle tool manifest requires its approved Gate A revision')
