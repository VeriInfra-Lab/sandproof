"""Independently reduce one archived ordinary protected carrier trial."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
import hashlib
import json
from pathlib import Path
import sqlite3
from contextlib import closing

from _gate_a_saved_b import verify_files
from _retained_fork_acceptance import matrix_revisions
from tools.system_acceptance import private_path
from training_checkpoint_normal_fork4_verify import record, require, verify_slice


def verify_business(result):
    report = record(result, 'gate-a-save-result.json')
    revisions = matrix_revisions(False)
    require(report['kind'] == 'production-whole-root-carrier-maintenance' and report['complete'] is True
            and report['carrier_revisions'] == list(revisions), 'wrong completed ordinary carrier trial')
    old = verify_slice(result, 'v6', revisions[0], 1)
    new = verify_slice(result, 'v7', revisions[1], 1)
    require(old['save']['deployment'] == new['save']['deployment']
            and old['save']['owner'] == new['save']['owner']
            and old['checkpoint'] != new['checkpoint'], 'independent Bs must share the original deployment')
    append = result/'append-carrier'
    intent = record(append, 'append-intent.json')
    first = record(append, 'append-first.json')
    replay = record(append, 'append-readback.json')
    require(first['added'] == revisions[1] == replay['replay']['added']
            and first['already_registered'] is False and replay['replay']['already_registered'] is True
            and first['revision'] + 1 == replay['replay']['revision']
            and intent['original_readback'] == replay['original_readback']
            and intent['redis'] == replay['redis']
            and intent['original_readback']['checkpoint'] == old['checkpoint'],
            'append did not persist exactly one new registration while retaining original B')
    approval = record(result, 'carrier-initial-approval.json')
    role_pins = record(result, 'matrix-roles-approved.json')['config_sha256']
    require(approval['original_v6'] == revisions[0] and approval['added_v7'] == revisions[1]
            and approval['config_sha256'] == {key: role_pins[key]
                 for key in ('single-center.json', 'single-host.json', 'v6-center.json', 'v6-host.json')},
            'independent unpublished single/expanded role review differs')
    directory = result/'retire-original'
    refused = record(directory, 'cutoff-referenced-first.json')
    require(refused == dict(returncode=1, reason='cache cutoff refused or references remain'),
            'original live reference did not prevent a cache cutoff')
    item = record(directory, 'cutoff-first.json')
    require(item == record(directory, 'cutoff-replay.json')
            == record(directory, 'cutoff-referenced-intent.json')['cache']
            == record(directory, 'cutoff-intent.json')['cache'],
            'cutoff and replay must name the once-referenced original cache')
    bundle = record(result/'save-v6', 'gate-a-saved-b.json')
    original = bundle['adoption']
    material = record(directory, 'old-material-before-delete.json')
    retired = record(directory, 'old-b-retired.json')
    permit = retired['retirement']['permit']
    delete = retired['delete']
    require(item == dict(node=original['plan']['source']['node'], revision=revisions[0], digest=original['plan']['template'])
            and material == dict(operation=old['save'], checkpoint=old['checkpoint'], manifest=old['manifest_sha256'],
                                 seal=original['seal'], bytes=original['adopted_bytes'], files=original['plan']['files'])
            and delete['outcome'] == dict(state='ready', completion=dict(kind='deleted', checkpoint=old['checkpoint']))
            and permit == dict(saving_operation=old['save'], host=item['node'], checkpoint=old['checkpoint'],
                               manifest=list(bytes.fromhex(old['manifest_sha256'])),
                               adoption=bundle['redis']['record']['progress']['disposition']['adoption'],
                               cutoff=dict(kind='deleted', operation=delete['operation']))
            and retired['retirement']['released_bytes'] == material['bytes'] and any(retired['retirement']['evidence']),
            'old logical B and its physical retirement do not bind the separate old cache')
    database = private_path(result/'db/controller.db')
    with closing(sqlite3.connect(f'{database.as_uri()}?mode=ro&immutable=1', uri=True)) as conn:
        [(binding, removed)] = conn.execute(
            'SELECT binding, removed FROM host_checkpoint_material_retirement WHERE checkpoint=?',
            (old['checkpoint'],)).fetchall()
    require(removed == 1 and json.loads(binding) == permit and hashlib.sha256(binding).hexdigest() == retired['host_sha256'],
            'archived SQLite lost the exact original B retirement')
    physical = record(directory, 'retire-cache-intent.json')
    receipt = record(directory, 'retire-cache-readback.json')
    proof = record(directory, 'retire-cache-first.json')
    cache_key = hashlib.sha256(item['revision'].encode() + b'\0' + bytes(item['digest'])).hexdigest()
    require(receipt['receipt'] == proof == dict(
        dependency=item['digest'], object=list(hashlib.sha256(cache_key.encode()).digest()),
        manifest=list(bytes.fromhex(physical['manifest_sha256'])), device=physical['device'], inode=physical['inode']),
        'actual cache retirement receipt differs from its physical original')
    before, after = receipt['before'], receipt['after']
    require(before == physical['original_project']
            and all(before[key] == after[key] for key in ('filesystem_device', 'filesystem_uuid', 'project_id', 'capture_project_id'))
            and physical['original_allocated_bytes'] == receipt['original_allocated_bytes'] > 0
            and after['volume_free_bytes'] > before['volume_free_bytes']
            and (before['project_id'] != before['capture_project_id']
                 or after['capture_project_used_bytes'] < before['capture_project_used_bytes']),
            'original cache retirement did not release physical capacity')
    retained = record(directory, 'retained-b-after-retirement.json')
    require(retained['checkpoint'] == new['checkpoint'], 'independent new B did not survive cache retirement')
    verify_files(record(result/'save-v7', 'gate-a-saved-b.json'), result/'adopted-v7', original=False)
    return dict(old_v6=old, new_v7=new, cache=item, old_retired=True, cache_released=True)


def verify_final(job, candidate, lease):
    result = private_path(job/'result', directory=True)
    archive = record(result, 'matrix-archive-verification.json')
    stopped = record(result, 'scenario-stopped.json')
    teardown = record(result, 'teardown-verdict.json')
    plan = record(result, 'deployment-input.json')
    require(plan['head'] == archive['candidate'] == teardown['candidate'] == candidate
            and archive['lease'] == stopped['host_lease_identity'] == lease
            and stopped['physical_audit'] == 'Free' and stopped['original_vmm_exited'] is stopped['managers_exited'] is True
            and all(teardown[key] is True for key in ('original_lease_released', 'test_volume_removed', 'trial_cgroups_removed')),
            'original carrier trial was not independently settled')
    business = verify_business(result)
    require(business == archive['carrier_maintenance'], 'pre-teardown protected reviewer differs')
    return dict(candidate=candidate, physical_teardown=teardown, **business)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--job', type=Path, required=True)
    parser.add_argument('--candidate', required=True)
    parser.add_argument('--lease-file', type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(verify_final(args.job, args.candidate, private_path(args.lease_file).read_text().strip()),
                     sort_keys=True))
