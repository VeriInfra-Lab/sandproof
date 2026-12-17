"""Validate approved isolated checkpoint images and the exact original worker."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import re

from _hot_fanout_config import (
    WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION, WHOLE_ROOT_B_ONLY_V7_REVISION,
    WHOLE_ROOT_GATE_C_REVISION, WHOLE_ROOT_GATE_C_REVISIONS, WHOLE_ROOT_GATE_C_V3_REVISION,
    WHOLE_ROOT_FREEZE_EVIDENCE_REVISION, WHOLE_ROOT_NORMAL_FORK4_REVISION,
    WHOLE_ROOT_CAPTURE_DIAG_REVISION, WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION,
    WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION, WHOLE_ROOT_DEFAULTS_REVISION, WHOLE_ROOT_REVISIONS,
    WHOLE_ROOT_TEMPLATE_ID, descriptor_digest,
)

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

WHOLE_ROOT_BOOT_REVISION = 'stable-memcg-boot-v2'
WHOLE_ROOT_BOOT_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/6849a1b503ee466ca8a7383522a9f7e7/product')
WHOLE_ROOT_BOOT_RECEIPT = '3b748d8ab023e786439b59f41cbe9ddb1798b85165e799dfa7d6e2a23bb7f42e'
WHOLE_ROOT_BOOT_TOOLS = '0734ebf8d7e14e3b83d180bb933cbd84a750c09f90a580f809a1e9ca577b79b7'

WHOLE_ROOT_DEFAULTS_RECEIPT = 'dd3e2d10c43741233a5ac42a59854bc15808cac3804388a79da7fcc4173ab870'

WHOLE_ROOT_CAPTURE_DIAG_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/a4a9a1143d81480a8d681d72774e34e1/product')
WHOLE_ROOT_CAPTURE_DIAG_RECEIPT = '592aa60fe7a3117a3220fbc1c3ff5293a0666c3e8d87580bba1f7cbb206b5c19'
WHOLE_ROOT_CAPTURE_DIAG_TOOLS = '03c4ac6b6c688842eac29a3414fe442966c82a521beac03ae659d2f022e97030'

WHOLE_ROOT_CAPTURE_DIAG_V5_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/3b25cc3a4b9c435fb5a70a5b3699e960/product')
WHOLE_ROOT_CAPTURE_DIAG_V5_RECEIPT = 'e2ecc21b75501f369db9a299836ffcefc2db92edd8199d2f9fc35f937ed64ed6'
WHOLE_ROOT_CAPTURE_DIAG_V5_TOOLS = '02c962fa068883ccaffc863c988b6da2ca2b6dd6d9e79605cfa3a700bce0018e'

WHOLE_ROOT_CAPTURE_DIAG_V6_SOURCE = Path('/var/lib/sandproof-retention/ning/payloads/7b25029dd0bd4c728759473c549f5fe2/product')
WHOLE_ROOT_CAPTURE_DIAG_V6_RECEIPT = '5c7d38c40ab6e13b22f24b7c6bdf3765a5043eb96876f4b31e8b4bfc77ebf2bc'
WHOLE_ROOT_CAPTURE_DIAG_V6_TOOLS = 'c415cee17e45285feeaa00abdda24e927010f0c3b1f7e968ed2bc9b9b0ff7d7b'

SEALED = {
    WHOLE_ROOT_FREEZE_EVIDENCE_REVISION: (
        None, '748716b9184cd4ccef7a4a2180aacedfd8bcc3e3104ad1c2978d47650a9b4652',
        '6b574b01733fcb70da671b4bb87841ed9ccba72a72cdb029a473dca5645dac4e',
        'Gate B original Restore freeze evidence',
    ),
    WHOLE_ROOT_A_SAVE_CLEANUP_R3_REVISION: (
        Path('/var/lib/sandproof-retention/ning/payloads/e6dd00faa2644190bf2392f878a12040/product'),
        'fb964017890bde2d85d04f3713fca6524f35abd4bdd1d07132259ac8018a9a70',
        '95ce8f826e6931cb0a0ecb0ef839098e6dc7752d9d05c4b6131e4dd942eece68',
        'Gate A whole root Save cleanup r3',
    ),
    WHOLE_ROOT_GATE_C_REVISION: (
        Path('/var/lib/sandproof-retention/ning/payloads/a231d29a8cf8411db2c4cdd30085efd1/product'),
        'ee2f272720f11f483dd877e6731bcf2b1dd8f412f112398ecf6d6554b0771b1b',
        'e2639be34caebb34dbe0ff6d7daeb73120c9a4bd43b03838f3c3538b4df5559b',
        'Gate C whole root v2',
    ),
    WHOLE_ROOT_GATE_C_V3_REVISION: (
        Path('/var/lib/sandproof-retention/ning/payloads/c3118771cf274e0ab413006272c6aabe/product'),
        '70be4f3682deb6a664bd42ff9021a5ee7d2a7d42d9fe47f31df3d9cbb33e90f1',
        'c85be2446cfe2c1cddf07a166302e9ce2c65f281d9da20581437e39c10dc8a15',
        'Gate C whole root v3',
    ),
    WHOLE_ROOT_NORMAL_FORK4_REVISION: (None, '9b4cc75541ba38b78b6de5078ce8827e7155b911e3ce718e481e4c1f222fa47e',
                                      'ae67f4822beae20dddb851a87459d9b87e78bec7411072164b0894084b6fca8e',
                                      'Gate B ordinary four-branch whole root'),
    WHOLE_ROOT_B_ONLY_V7_REVISION: (Path('/var/lib/sandproof-retention/ning/payloads/27414595da2541588e04bdb62e2bc933/product'),
                                '4944b5d00575c2a3898e86a72762c210662f18f8caf7060b1cef3299cde69511',
                                'f689db7b01fe7d6e5d2c765dc26d132be78afe086b7b075cbcb457a9185cfb0e', 'Gate B whole root v7'),
    WHOLE_ROOT_CAPTURE_DIAG_V6_REVISION: (WHOLE_ROOT_CAPTURE_DIAG_V6_SOURCE, WHOLE_ROOT_CAPTURE_DIAG_V6_RECEIPT,
                                          WHOLE_ROOT_CAPTURE_DIAG_V6_TOOLS, 'Gate B whole root Save diagnosis v6'),
    WHOLE_ROOT_CAPTURE_DIAG_V5_REVISION: (WHOLE_ROOT_CAPTURE_DIAG_V5_SOURCE, WHOLE_ROOT_CAPTURE_DIAG_V5_RECEIPT,
                                          WHOLE_ROOT_CAPTURE_DIAG_V5_TOOLS, 'Gate B whole root Save diagnosis v5'),
    WHOLE_ROOT_CAPTURE_DIAG_REVISION: (WHOLE_ROOT_CAPTURE_DIAG_SOURCE, WHOLE_ROOT_CAPTURE_DIAG_RECEIPT,
                                       WHOLE_ROOT_CAPTURE_DIAG_TOOLS, 'Gate B whole root Save diagnosis'),
    RECYCLE_REVISION: (RECYCLE_SOURCE, RECYCLE_RECEIPT, RECYCLE_TOOLS, 'Gate A recycle'),
    MEMCG_REVISION: (MEMCG_SOURCE, MEMCG_RECEIPT, MEMCG_TOOLS, 'Gate B memcg'),
    PREPARE_OBSERVE_REVISION: (PREPARE_OBSERVE_SOURCE, PREPARE_OBSERVE_RECEIPT,
                               PREPARE_OBSERVE_TOOLS, 'Gate B Prepare observation'),
    RESTORE_DETAIL_REVISION: (RESTORE_DETAIL_SOURCE, RESTORE_DETAIL_RECEIPT,
                              RESTORE_DETAIL_TOOLS, 'Gate B Restore detail'),
    WORK_MODE_REVISION: (WORK_MODE_SOURCE, WORK_MODE_RECEIPT, WORK_MODE_TOOLS, 'Gate B work mode'),
    WHOLE_ROOT_REVISION: (WHOLE_ROOT_SOURCE, WHOLE_ROOT_RECEIPT, WHOLE_ROOT_TOOLS, 'Gate B whole root'),
    WHOLE_ROOT_BOOT_REVISION: (WHOLE_ROOT_BOOT_SOURCE, WHOLE_ROOT_BOOT_RECEIPT, WHOLE_ROOT_BOOT_TOOLS,
                               'Gate B whole root boot repair'),
    WHOLE_ROOT_DEFAULTS_REVISION: (WHOLE_ROOT_BOOT_SOURCE, WHOLE_ROOT_DEFAULTS_RECEIPT, WHOLE_ROOT_BOOT_TOOLS,
                                   'Gate B whole root SDK defaults'),
    MEMCG_SDK_REVISION: (MEMCG_SDK_SOURCE, MEMCG_SDK_RECEIPT, MEMCG_SDK_TOOLS, 'Gate B live Restore'),
}


def canonical_sha256(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def verify_sealed(receipt, manifest, projected_root, sealed_source):
    revision = receipt['binding']['revision']
    source, receipt_digest, tools_digest, label = SEALED[revision]
    if source is None:
        if sealed_source is None:
            raise ValueError(f'{label} donor needs its protected source path')
        source = Path(sealed_source)
        if not source.is_absolute() or source.resolve(strict=True) != source or source.name != 'product':
            raise ValueError(f'invalid protected {label} source path')
    elif sealed_source is not None and Path(sealed_source) != source:
        raise ValueError('sealed donor source path changed')
    root = source
    if projected_root is not None:
        root = Path(projected_root)
        expected = 'donor-v7' if revision == WHOLE_ROOT_NORMAL_FORK4_REVISION else 'donor'
        if re.fullmatch(r'/run/sb\.[A-Za-z0-9]{4}/' + expected, str(root)) is None:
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


def verify_assets(receipt, manifest, *, projected_root=None, gate_b=False, gate_c=False, sealed_source=None):
    entries = manifest.get('files')
    pin = receipt['native_hot_fanout']['template']
    binding = receipt['binding']
    isolated = (receipt.get('isolated_bc') is True and receipt.get('isolated_gate_a') is False
                if gate_b or gate_c else receipt.get('isolated_gate_a') is True)
    if gate_c:
        if (gate_b or receipt.get('isolated_whole_vm') is not True
                or binding['revision'] not in WHOLE_ROOT_GATE_C_REVISIONS
                or binding['revision'] not in SEALED):
            raise ValueError('unregistered exact whole-root Gate C donor')
    elif binding['revision'] in WHOLE_ROOT_GATE_C_REVISIONS:
        raise ValueError('Gate C media cannot substitute for Gate A/B assets')
    revisions = (MEMCG_REVISION, PREPARE_OBSERVE_REVISION, RESTORE_DETAIL_REVISION,
                 MEMCG_SDK_REVISION, WORK_MODE_REVISION, *WHOLE_ROOT_REVISIONS) if gate_b else ('gate-a-v1', RECYCLE_REVISION)
    if gate_c:
        revisions = WHOLE_ROOT_GATE_C_REVISIONS
    whole_root = binding['revision'] in WHOLE_ROOT_REVISIONS
    if (receipt.get('workspace_profile_installed') is not True or not isolated
            or binding['template_id'] != (WHOLE_ROOT_TEMPLATE_ID if whole_root else 'workcheckpoint')
            or (whole_root
                and receipt.get('whole_root', {}).get('scope') != WHOLE_ROOT_SCOPE)
            or binding['owner'] != 1
            or binding['revision'] not in revisions
            or pin['checkpoint_id'] != 'workspace-start' or manifest.get('schema') != 1
            or type(entries) is not dict or not FILES <= set(entries)):
        gate = "C" if gate_c else "B" if gate_b else "A"
        raise ValueError(f'exact isolated Gate {gate} donor and protected registration assets required')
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
        verify_sealed(receipt, manifest, projected_root, sealed_source)
    elif canonical_sha256(manifest) in {record[2] for record in SEALED.values()}:
        raise ValueError('sealed tool manifest requires its approved Gate A revision')
