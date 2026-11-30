"""Export the exact static guest inputs for the isolated Gate A image builder."""
import argparse
import hashlib
import json
import os
from pathlib import Path

HERE = Path(__file__).resolve().parent
WORKLOAD = 'b' * 32
UNIT = 'sandproof-gate-a-workload.service'
ASSETS = (
    (HERE / 'gate_a_guest/workspace-static.json', '/etc/sandproof-checkpoint/workspace-static.json', 0o400),
    (HERE / 'gate_a_guest' / UNIT, '/etc/systemd/system/' + UNIT, 0o444),
    (HERE / 'gate_a_guest/workload.py', '/opt/sandproof-gate-a/workload.py', 0o400),
    (HERE / '_training_checkpoint_worker.py', '/opt/sandproof-gate-a/worker.py', 0o444),
    (HERE / 'gate_a_guest/health.py', '/opt/sandproof-gate-a/health', 0o500),
)


def bundle(output):
    os.umask(0o077)
    output = output.resolve()
    if output.is_relative_to(HERE.parents[1]):
        raise ValueError('private bundle destination must be outside the checkout')
    output.mkdir(mode=0o700)
    files = []
    for source, guest, mode in ASSETS:
        raw = source.read_bytes()
        if not 0 < len(raw) <= 32768:
            raise ValueError('unexpected static guest input size')
        name = Path(guest).name
        (output / name).write_bytes(raw)
        (output / name).chmod(0o400)
        files.append(dict(file=name, guest_path=guest, mode=f'{mode:04o}', bytes=len(raw),
                          sha256=hashlib.sha256(raw).hexdigest()))
    manifest = dict(schema=1, workload=WORKLOAD, files=files,
        enable=dict(path='/etc/systemd/system/multi-user.target.wants/' + UNIT,
                    target='/etc/systemd/system/' + UNIT))
    evidence = output / 'gate-a-guest.json'
    evidence.write_text(json.dumps(manifest, indent=2, sort_keys=True) + '\n')
    evidence.chmod(0o400)
    print(hashlib.sha256(evidence.read_bytes()).hexdigest())
    return manifest


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    bundle(parser.parse_args().output)
