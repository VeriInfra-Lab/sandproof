"""Validate the single line-2 image, including the exact original worker."""
import hashlib
from pathlib import Path
import re

WORKLOAD = 'b' * 32
WORKER = Path(__file__).with_name('_training_checkpoint_worker.py')
FILES = {
    '/etc/sandproof-checkpoint/workspace.json',
    '/etc/systemd/system/sandproof-checkpoint-worker.service',
    '/usr/lib/sandproof-checkpoint/gate-a-health',
    '/usr/lib/sandproof-checkpoint/gate-a-worker.py',
    '/opt/sandproof-hot-fanout/checkpoint.pyz',
}


def verify_assets(receipt, manifest):
    entries = manifest.get('files')
    pin = receipt['native_hot_fanout']['template']
    binding = receipt['binding']
    if (receipt.get('workspace_profile_installed') is not True or receipt.get('isolated_gate_a') is not True
            or (binding['template_id'], binding['revision'], binding['owner']) != ('workcheckpoint', 'gate-a-v1', 1)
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
