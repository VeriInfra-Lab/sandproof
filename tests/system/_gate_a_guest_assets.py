"""Validate approved isolated checkpoint images and the exact original worker."""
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

MEMCG_REVISION = 'memcg-stable-v1'
MEMCG_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/29fb709762054e7fb149e939e9d99c3f/product')
MEMCG_RECEIPT = '7263df4158a9308164b7ad60ffb6ec9ab9f7129d11c9d6d3da65c476476c7475'
MEMCG_TOOLS = 'ed06f22686d0726dfa93f406fde2b8b7fe4e0ff6b8daf9b9e0635deadc8eff29'

SEALED = {
    RECYCLE_REVISION: (RECYCLE_SOURCE, RECYCLE_RECEIPT, RECYCLE_TOOLS, 'Gate A recycle'),
    MEMCG_REVISION: (MEMCG_SOURCE, MEMCG_RECEIPT, MEMCG_TOOLS, 'Gate B memcg'),
}


def canonical_sha256(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def verify_sealed(receipt, manifest, projected_root):
    source, receipt_digest, tools_digest, label = SEALED[receipt['binding']['revision']]
    root = source
    if projected_root is not None:
        root = Path(projected_root)
        if re.fullmatch(r'/run/sb\.[A-Za-z0-9]{4}/donor', str(root)) is None:
            raise ValueError('invalid private checkpoint donor projection root')
    binding = receipt['binding']
    assets = {'kernel': 'kernel', 'rootfs': 'rootfs.ext4'}
    if any(binding[role]['path'] != str(root / name) for role, name in assets.items()):
        raise ValueError(f'sealed {label.removesuffix(" recycle")} donor asset path differs')
    if receipt['native_hot_fanout']['template']['descriptor_digest'] != list(descriptor_digest(binding)):
        raise ValueError(f'sealed {label.removesuffix(" recycle")} descriptor digest differs')
    # Projection changes exactly the two artifact paths and their derived descriptor.
    original = deepcopy(receipt)
    for role, name in assets.items():
        original['binding'][role]['path'] = str(source / name)
    original['native_hot_fanout']['template']['descriptor_digest'] = list(descriptor_digest(original['binding']))
    if canonical_sha256(original) != receipt_digest:
        raise ValueError(f'sealed {label} registration differs')
    if canonical_sha256(manifest) != tools_digest:
        raise ValueError(f'sealed {label} tool manifest differs')


def verify_assets(receipt, manifest, *, projected_root=None, gate_b=False):
    entries = manifest.get('files')
    pin = receipt['native_hot_fanout']['template']
    binding = receipt['binding']
    isolated = (receipt.get('isolated_bc') is True and receipt.get('isolated_gate_a') is False
                if gate_b else receipt.get('isolated_gate_a') is True)
    revisions = (MEMCG_REVISION,) if gate_b else ('gate-a-v1', RECYCLE_REVISION)
    if (receipt.get('workspace_profile_installed') is not True or not isolated
            or binding['template_id'] != 'workcheckpoint' or binding['owner'] != 1
            or binding['revision'] not in revisions
            or pin['checkpoint_id'] != 'workspace-start' or manifest.get('schema') != 1
            or type(entries) is not dict or not FILES <= set(entries)):
        raise ValueError(f'exact isolated Gate {"B" if gate_b else "A"} donor and protected registration assets required')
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
    if binding['revision'] in SEALED:
        verify_sealed(receipt, manifest, projected_root)
    elif canonical_sha256(manifest) in (RECYCLE_TOOLS, MEMCG_TOOLS):
        raise ValueError('sealed tool manifest requires its approved Gate A revision')
