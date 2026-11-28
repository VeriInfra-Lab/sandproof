"""List source changes and dependent inventories on the two fixed Unload candidates."""
import argparse
from graphlib import TopologicalSorter
import json
from pathlib import Path
import subprocess
import sys

AREA = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(AREA))
from archive import committed_inputs
import registered


CANDIDATES = {
    '735eaf9748b2f23e3b30b6a3184a5c47861c8ae1',
    '43f185b1fcdf5a6496f7a8bae607e93f666c97c2',
}
FREEZE = 'verification/stage1-protocol-inputs.sha256'


def source_impact(candidate):
    record, contents = committed_inputs(candidate)
    if record['commit'] not in CANDIDATES:
        raise ValueError('expected one of the two assemble-unload-candidate.sh outputs')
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
    try:
        report = source_impact(parser.parse_args().candidate)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(2, f'{error}\n')
    print(json.dumps(report, indent=2))
    sys.exit(1 if report['direct'] else 0)
