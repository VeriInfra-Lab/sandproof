"""Verify the ordinary v7 and Fork(4) evidence with the reviewed checkout."""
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

from _gate_a_saved_b import verify_files, workload_witness
from _retained_fork_acceptance import matrix_revisions
from tools.system_acceptance import json_file, private_path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def record(directory, name):
    return json_file(private_path(directory / name), limit=4*1024**2)


def space(row, phase):
    require(row['phase'] == phase and row['mount_scope'] == 'sdk-visible-root'
            and row['mountpoint'] == '/' and row['filesystem'] == 'overlayfs'
            and 0 <= row['available_bytes'] <= row['free_bytes'] <= row['total_bytes']
            and 0 <= row['free_inodes'] <= row['total_inodes'], 'guest runtime root statfs differs')
    return row['available_bytes']


def verify_slice(result, label, revision, count):
    save = result/f'save-{label}'
    fork = result/f'fork-{label}-n{count}'
    bundle = record(save, 'gate-a-saved-b.json')
    admission = bundle['adoption']
    require(admission['plan']['template_revision'] == revision,
            'public Save material has a different revision')
    require(record(save, 'original-save-replay.json') == bundle['save'], 'same-key Save replay differs')
    source_space = space(record(save, 'source-root-space.json'), 'saved-before-parent-exit')
    request = record(fork, 'cold-fork-request.json')
    view = record(fork, 'cold-fork-view.json')
    operation = view['operation']
    require(request['key'] == operation and request['request']['action']
            == dict(kind='fork', count=count, source=dict(kind='checkpoint', checkpoint=admission['checkpoint']))
            and view['outcome']['state'] == 'ready' and view['outcome']['completion']['kind'] == 'forked',
            'original Ready must select this exact B and count')
    require(record(fork, 'cold-fork-replay.json') == dict(request=request['request'], result=view,
                                                         original_allocation_unchanged=True),
            'same-key Fork replay changed')
    authority = record(fork, 'cold-authority.json')
    carrier = record(fork, 'carrier-physical.json')
    selected = record(fork, 'retained-carrier.json')
    runtime = bytes(bundle['whole_root_material']['writer_runtime']).hex()
    require(carrier['operation'] == selected['operation'] == authority['row']['plan']['operation'] == operation
            and carrier['revision'] == selected['create']['template_revision'] == revision
            and selected['create']['template_digest'] == admission['plan']['template']
            and carrier['reader_runtime_sha256'] == authority['host']['reader_runtime_sha256'] == runtime
            and authority['host']['completed'] == count and authority['host']['evidence'] == authority['center']['prepared']
            and authority['row']['plan']['historical']['captured'] == bundle['source']['execution']
            and bytes(authority['row']['plan']['input_manifest']).hex() == admission['manifest_sha256']
            and authority['row']['plan']['input_adoption'] == bundle['redis']['record']['progress']['disposition']['adoption'],
            'native Prepare, managed Create, original reader or adopted B differs')
    source = bundle['source']['physical']['source']
    require(carrier['parent'] == source and carrier['parent_exited'] is True
            and (source['boot_id'], source['pid'], source['start_time_ticks'])
            != tuple(carrier['carrier'][name] for name in ('boot_id', 'pid', 'start_time_ticks')),
            'original parent did not retire before a fresh physical carrier')
    executions = [item['execution'] for item in view['outcome']['completion']['branches']]
    ids = [execution['target']['branch'] for execution in executions]
    isolation = record(fork, 'isolation.json')
    require(len(ids) == len(set(ids)) == count
            and {row['session'] for row in executions} == {carrier['session']}
            and carrier['session'] != bundle['source']['execution']['session']
            and isolation['operation'] == operation and isolation['branches'] == ids
            and isolation['saved_manifest_sha256'] == admission['manifest_sha256'],
            'branch targets or unchanged B do not bind one carrier')
    require(len(isolation['siblings']) == count-1
            and all(sibling['home_content'] == bundle['source']['home_content'] for sibling in isolation['siblings']),
            'a sibling did not retain the original home')
    if count == 4:
        rows = isolation['sdk_writes']
        require(len(rows) == count, 'one SDK write/read witness per branch required')
        for ordinal, row in enumerate(rows):
            expected = f"{bundle['source']['home_content']}:{ordinal}:command".encode()
            require(row['ordinal'] == ordinal and row['peer_ordinals_absent'] == sorted(set(range(count))-{ordinal})
                    and row['path'].startswith('/home/ubuntu/') and row['path'].endswith(f'.branch-{ordinal}')
                    and row['final_sha256'] == hashlib.sha256(expected).hexdigest(),
                    'ordinary branch write does not match its isolated witness')
    available = []
    for ordinal, branch in enumerate(ids):
        witness = record(fork, f'branch-{ordinal}.json')
        old, new = workload_witness(witness['before'], 12), workload_witness(witness['after'], 13)
        original = bundle['source']['sdk']
        require(witness['sdk_defaults'] == dict(uid=1000, user='ubuntu', workdir='/home/ubuntu')
                and witness['home_content'] == bundle['source']['home_content']
                and witness['system']['sdk_read_write_agreed'] is True
                and old['pid'] == new['pid'] == original['pid']
                and old['nonce'] == new['nonce'] == original['nonce'] and old['start_ticks'] == new['start_ticks'],
                'ordinary SDK, original RAM and FD continuity differ')
        available.append(space(record(fork, f'branch-{ordinal}-root-space.json'), 'ready-before-sdk-writes'))
        closed = record(fork, f'close-{ordinal}-readback.json')
        require(closed == dict(operation=operation, branch=branch, old_token=401, reconnect=404),
                'Close did not revoke this exact branch')
    release = record(fork, 'cold-resource-settlement.json')
    settlement = release['settlement']
    require(release['operation'] == operation and release['branch_settlement']['historical_executions'] == 0
            and release['carrier_release']['session'] == carrier['session']
            and release['carrier_release']['position_released'] is True
            and release['carrier_release']['original_source_exited'] is True
            and settlement['center_reserved_resources'] == dict(instances=0, cpu=0, memory_bytes=0, disk_bytes=0)
            and settlement['material_reserved_bytes'] == settlement['material_use_pins'] == 0
            and settlement['result_retention_not_bypassed'] is True,
            'whole-host branch settlement differs')
    return dict(save=admission['operation'], fork=operation, checkpoint=admission['checkpoint'],
                manifest_sha256=admission['manifest_sha256'], revision=revision, reader_runtime_sha256=runtime,
                source_visible_available_bytes=source_space, carrier_visible_available_bytes=available)


def verify_business(result):
    report = record(result, 'gate-a-save-result.json')
    revisions = matrix_revisions(True)
    require(report['normal_fork4_revisions'] == list(revisions) and report['complete'] is True,
            'expected completed exact normal matrix')
    old = verify_slice(result, 'v7', revisions[0], 1)
    new = verify_slice(result, 'fork4', revisions[1], 4)
    require(old['save']['deployment'] == new['save']['deployment'] and old['save']['owner'] == new['save']['owner']
            and old['manifest_sha256'] != new['manifest_sha256'] and old['checkpoint'] != new['checkpoint']
            and old['reader_runtime_sha256'] != new['reader_runtime_sha256'], 'expected two independent self-readers')
    return dict(old_v7=old, normal_fork4=new)


def verify_final(job, candidate, expected_lease):
    result = private_path(job / 'result', directory=True)
    plan = record(result, 'deployment-input.json')
    report = record(result, 'gate-a-save-result.json')
    stopped = record(result, 'scenario-stopped.json')
    teardown = record(result, 'teardown-verdict.json')
    archive = record(result, 'matrix-archive-verification.json')
    require(len(expected_lease) == 64 and plan['head'] == archive['candidate'] == teardown['candidate'] == candidate
            and archive['lease'] == report['host_lease_identity'] == stopped['host_lease_identity'] == expected_lease
            and stopped['original_vmm_exited'] is stopped['managers_exited'] is True
            and stopped['physical_audit'] == 'Free' and all(teardown[key] is True for key in
                ('original_lease_released', 'test_volume_removed', 'trial_cgroups_removed')),
            'exact normal result, original trial and independent physical teardown differ')
    verification = verify_business(result)
    require(archive['normal_fork4'] == verification, 'pre-teardown business verification differs')
    for label in ('v7', 'fork4'):
        bundle = record(result/f'save-{label}', 'gate-a-saved-b.json')
        verify_files(bundle, result/f'adopted-{label}', original=False)
    return dict(candidate=candidate, physical_teardown=teardown, **verification)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--job', type=Path, required=True)
    parser.add_argument('--candidate', required=True)
    parser.add_argument('--lease-file', type=Path, required=True,
                        help='private separate coordinator lease file, never echoed')
    args = parser.parse_args()
    lease = private_path(args.lease_file).read_text().strip()
    print(json.dumps(verify_final(private_path(args.job, directory=True), args.candidate, lease), sort_keys=True))
