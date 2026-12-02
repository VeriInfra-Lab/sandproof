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

PREPARE_OBSERVE_REVISION = 'memcg-prepare-observe-v1'
PREPARE_OBSERVE_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/c4ff9bb8dc2c4871ba708819bbf15a2a/product')
PREPARE_OBSERVE_RECEIPT = '11fd591f1999dd8d3b6e26bdba6c79e4890544e20f93bd48b74658f0fd567dca'
PREPARE_OBSERVE_TOOLS = '809b34eb1fbe4f5a0c185d8c76022afdb6cff2af6f71e6a2234bed94962e42a0'

RESTORE_DETAIL_REVISION = 'memcg-restore-detail-v1'
RESTORE_DETAIL_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/c15991fae2054b779301a09344e01556/product')
RESTORE_DETAIL_RECEIPT = '82278ed14f554f183ad75278b61cc6686e9d54d86cb8447f4b79302507722165'
RESTORE_DETAIL_TOOLS = 'b1050f2ba25cdf41418a7c8a202000a2ed1d128d12e3011a25a0ed6883629413'

WORK_MODE_REVISION = 'memcg-work-mode-v1'
WORK_MODE_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/8bd0ea61616e472baea5cab02ae87bb8/product')
WORK_MODE_RECEIPT = '60da4c1a7dd13e25443addca5fa7d13253492d4c48af157045f824efe99f93ad'
WORK_MODE_TOOLS = 'd69379323e47e9272d9bc9867813dbf88f4a647c96117c1adef66e6c9d85885f'

MEMCG_SDK_REVISION = 'memcg-stable-sdk-v1'
MEMCG_SDK_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/5852b771ef9640ef8af90d2caadfd777/product')
MEMCG_SDK_RECEIPT = '8fd4c2094c8b3c671c9d32ed47ffb726e4c84a310f4e856f4b9231acce4afb6a'
MEMCG_SDK_TOOLS = 'e23be2d98e9dc64dce06769fb75195f5aec9f9f1b8adbf56ba3c7ff9c93e83cb'

WHOLE_ROOT_SCOPE = 'training-whole-root-v1'
WHOLE_ROOT_REVISION = 'stable-memcg-v1'
WHOLE_ROOT_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/b2353b008eea4182b12b87d2731ec0b1/product')
WHOLE_ROOT_RECEIPT = '1c247498e52bc0891104ff7a58ea18fb1b8def81cd7599ab873d202aa49dbb9d'
WHOLE_ROOT_TOOLS = 'b369a63f0c359bfd5cbeba44e2578064927c1dc8a0d0254fc6f79f5a678e28eb'

SEALED = {
    RECYCLE_REVISION: (RECYCLE_SOURCE, RECYCLE_RECEIPT, RECYCLE_TOOLS, 'Gate A recycle'),
    MEMCG_REVISION: (MEMCG_SOURCE, MEMCG_RECEIPT, MEMCG_TOOLS, 'Gate B memcg'),
    PREPARE_OBSERVE_REVISION: (PREPARE_OBSERVE_SOURCE, PREPARE_OBSERVE_RECEIPT,
                               PREPARE_OBSERVE_TOOLS, 'Gate B Prepare observation'),
    RESTORE_DETAIL_REVISION: (RESTORE_DETAIL_SOURCE, RESTORE_DETAIL_RECEIPT,
                              RESTORE_DETAIL_TOOLS, 'Gate B Restore detail'),
    WORK_MODE_REVISION: (WORK_MODE_SOURCE, WORK_MODE_RECEIPT, WORK_MODE_TOOLS, 'Gate B work mode'),
    WHOLE_ROOT_REVISION: (WHOLE_ROOT_SOURCE, WHOLE_ROOT_RECEIPT, WHOLE_ROOT_TOOLS, 'Gate B whole root'),
    MEMCG_SDK_REVISION: (MEMCG_SDK_SOURCE, MEMCG_SDK_RECEIPT, MEMCG_SDK_TOOLS, 'Gate B live Restore'),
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
    revisions = (MEMCG_REVISION, PREPARE_OBSERVE_REVISION, RESTORE_DETAIL_REVISION, MEMCG_SDK_REVISION, WORK_MODE_REVISION, WHOLE_ROOT_REVISION) if gate_b else ('gate-a-v1', RECYCLE_REVISION)
    if (receipt.get('workspace_profile_installed') is not True or not isolated
            or binding['template_id'] != ('wholecheckpoint' if binding['revision'] == WHOLE_ROOT_REVISION else 'workcheckpoint')
            or (binding['revision'] == WHOLE_ROOT_REVISION
                and receipt.get('whole_root', {}).get('scope') != WHOLE_ROOT_SCOPE)
            or binding['owner'] != 1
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
    elif canonical_sha256(manifest) in (RECYCLE_TOOLS, MEMCG_TOOLS, PREPARE_OBSERVE_TOOLS, RESTORE_DETAIL_TOOLS, MEMCG_SDK_TOOLS, WORK_MODE_TOOLS, WHOLE_ROOT_TOOLS):
        raise ValueError('sealed tool manifest requires its approved Gate A revision')
