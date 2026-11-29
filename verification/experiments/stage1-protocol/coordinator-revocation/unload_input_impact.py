"""List source changes and dependent inventories on the fixed coordinator candidates."""
import argparse
from difflib import unified_diff
from graphlib import TopologicalSorter
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

AREA = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(AREA))
from archive import committed_inputs
import registered


FREEZE = 'verification/stage1-protocol-inputs.sha256'


def candidate_inputs(candidate):
    record, contents = committed_inputs(candidate)
    assembler = Path(__file__).with_name('assemble-unload-candidate.sh')
    catalog = subprocess.check_output(['bash', assembler, '--list'], text=True)
    for line in catalog.splitlines():
        stage, _, head, tree = line.split()
        if (record['commit'], record['tree']) == (head, tree):
            return stage, record, contents
    raise ValueError('expected a fixed assemble-unload-candidate.sh output')


def reviewed_digest_patch(candidate):
    stage, record, contents = candidate_inputs(candidate)
    # Each digest identifies the exact inventory used by the registered
    # component after checking the original program and both Rust mutations.
    reviewed = {
        '1107': 'e0fce2a2535871afac90befdba89d1d673368c4ec40ce12b989e97dbbe3a1c95',
        '1112': '4c9b0c4aecf904f345f89e82575da95155484bb4bb19f4d698633ad80f07e723',
    }
    if stage not in reviewed:
        raise ValueError(f'no reviewed digest provider update for #{stage}')
    area = 'verification/experiments/stage1-protocol/'
    inventory = area + 'digest-uses/inventory.json'
    provider = area + 'registered.py'
    before_sha = 'f0f7d2a571cdd460769cd79bb021d3f0466ff5677dda20e5a1297708fecb5801'
    before = contents[inventory]
    if sha256(before).hexdigest() != before_sha:
        raise ValueError('digest-uses inventory differs from the reviewed input')
    original = json.loads(before)
    old_hash = original['providers'][provider]
    new_hash = record['files'][provider]['sha256']
    after = before.replace(old_hash.encode(), new_hash.encode(), 1)
    original['providers'][provider] = new_hash
    if sha256(after).hexdigest() != reviewed[stage] or json.loads(after) != original:
        raise ValueError('digest provider differs from the completed component run')
    return ''.join(unified_diff(before.decode().splitlines(True), after.decode().splitlines(True),
                                fromfile='a/' + inventory, tofile='b/' + inventory))


def source_impact(candidate):
    _, record, contents = candidate_inputs(candidate)
    # Take the field selection from the passing tool checkout's original full
    # registry. Historical fields such as original_inputs are outside this pass.
    groups = registered.validate_metadata_inputs()
    rows = []
    for group in sorted(groups):
        owner, field = group.rsplit(':', 1)
        reference = json.loads((registered.ROOT / owner).read_bytes())[field]
        current = json.loads(contents[owner])[field]
        if reference.keys() != current.keys():
            raise ValueError('registered source names changed in ' + group)
        rows.extend((owner, field, source, value) for source, value in current.items())

    direct = sorted((owner, field, source) for owner, field, source, value in rows
                    if record['files'][source]['sha256'] != value)
    affected = {owner for owner, _, _ in direct}
    while True:
        consumers = {owner for owner, _, source, _ in rows if source in affected}
        if consumers <= affected:
            break
        affected.update(consumers)

    dependencies = sorted((owner, field, source) for owner, field, source, _ in rows
                          if source in affected)
    order = TopologicalSorter()
    for owner in sorted(affected):
        order.add(owner)
    for owner, _, provider in dependencies:
        order.add(owner, provider)
    frozen = {line.split('  ', 1)[1] for line in contents[FREEZE].decode().splitlines()}
    return dict(candidate=record['commit'], registered_groups=len(groups), source_rows=len(rows),
                direct=direct, dependent_inventory_inputs=dependencies,
                provider_first=list(order.static_order()), in_root_freeze=sorted(affected & frozen))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('candidate', type=Path)
    parser.add_argument('--digest-provider-patch', action='store_true',
                        help='emit the reviewed digest-uses input change for #1107 or #1112')
    args = parser.parse_args()
    try:
        if args.digest_provider_patch:
            sys.stdout.write(reviewed_digest_patch(args.candidate))
            sys.exit(0)
        report = source_impact(args.candidate)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(2, f'{error}\n')
    print(json.dumps(report, indent=2))
    sys.exit(1 if report['direct'] else 0)
