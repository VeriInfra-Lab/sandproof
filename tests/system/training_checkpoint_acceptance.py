"""Select training checkpoint product scenarios and read back their receipts.

A supervisor owning the deployment and fault controls supplies raw evidence.
This reader does not contact a service or modify a lease.
"""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
from dataclasses import asdict, dataclass
import errno
import hashlib
import json
from pathlib import Path
import re
import sys


SDK_COMMIT = 'ccaf9fc0ffe6ac39c7ec786af7608ab1de19467b'
ASSETS = ('configuration', 'inputs', 'template', 'center', 'host', 'redis',
          'guest', 'kernel', 'rootfs', 'firecracker', 'jailer', 'deltafs', 'criu')
SOURCES = ('public-http', 'e2b-sdk', 'center-redis', 'host-sqlite', 'linux-kvm')
RESOURCES = ('processes', 'vmms', 'cgroups', 'ports', 'slots', 'volumes',
             'storage_references', 'center_reservations')
TIMINGS = ('request_to_safe_boundary', 'safe_boundary_to_hot_ready',
           'safe_boundary_to_cold_durable', 'request_to_saved',
           'freeze_c_to_available', 'available_to_first_command', 'request_to_batch_ready')


@dataclass(frozen=True)
class Scenario:
    batch: str
    steps: tuple[str, ...]
    fault: str | None = None
    target: str = 'session'
    fork_count: int = 0
    result: str = 'ready'


RESTORE = ('b12', 'saved', 'c20', 'operation', 'after', 'first-command')
FORK = ('b12', 'saved', 'c20', 'operation', 'children', 'c21')
RESUME = ('b12', 'saved', 'c20', 'unloaded', 'operation', 'after', 'first-command')
CASES = {
    'session-restore': Scenario('B', RESTORE),
    'branch-restore': Scenario('B', RESTORE, target='branch'),
    'selection-abort': Scenario('B', ('b12', 'saved', 'c20', 'fault', 'operation', 'c21'),
                                'selection.before-commit', result='failed'),
    'selection-reply-loss': Scenario(
        'B', ('b12', 'saved', 'c20', 'writer-started', 'fault', 'operation', 'replay',
              'writer-exit', 'old-authority-denied', 'after', 'first-command'),
        'selection.after-commit.before-public-reply'),
    **{f'historical-fork-{n}': Scenario('B', FORK, fork_count=n) for n in (1, 2, 4)},
    'parent-offline': Scenario(
        'B', ('b12', 'saved', 'parent-vmm-exit', 'operation', 'children'), fork_count=1),
    'delete-shared': Scenario(
        'B', ('b12', 'saved', 'reader-pinned', 'delete', 'reader-complete',
              'new-reader-denied', 'reference-released', 'operation')),
    'save-enospc': Scenario(
        'B', ('b12', 'saved', 'c20', 'fault', 'operation', 'c21', 'prior-save-readable'),
        'material.write.enospc', result='failed'),
    'fork-partial-start': Scenario(
        'B', ('b12', 'saved', 'c20', 'fault', 'partial-cleaned', 'operation', 'c21'),
        'fork.after-first-start.before-next-start', fork_count=4, result='failed'),
    'coexistence-budget': Scenario(
        'B', ('b12', 'saved', 'c20', 'fault', 'operation', 'c21'),
        'restore.reserve.coexistence-denied', result='rejected'),
    'resume-idle-device': Scenario('C', RESUME),
    'resume-active-branches': Scenario(
        'C', ('b12', 'saved', 'branches-before', 'c20', 'unloaded', 'operation',
              'old-authority-denied', 'branches-after', 'after', 'first-command'), fork_count=2),
    'snapshot-vs-delete': Scenario(
        'C', ('b12', 'saved', 'unloaded', 'fault', 'operation', 'new-reader-denied',
              'old-authority-denied'), 'resume.before-publish.concurrent-delete'),
    'snapshot-vs-expiry': Scenario(
        'C', ('b12', 'saved', 'unloaded', 'fault', 'operation', 'new-reader-denied',
              'old-authority-denied'), 'resume.before-publish.concurrent-expiry'),
    **{
        f'{store}-{phase}-commit': Scenario(
            'C', ('b12', 'saved', 'c20', 'unloaded', 'fault', 'operation', 'replay',
                  'old-authority-denied', 'after', 'first-command'),
            f'{store}.{phase}-commit')
        for store in ('redis', 'sqlite')
        for phase in ('before', 'after')
    },
}


def require(condition, context):
    if not condition:
        raise ValueError(context)


def fields(value, names, context):
    require(type(value) is dict and set(value) == set(names), context)


def integer(value, minimum=0, maximum=2**64 - 1):
    return type(value) is int and minimum <= value <= maximum


def identifier(value):
    return type(value) is str and re.fullmatch(r'[a-zA-Z0-9_.:/-]{1,160}', value) is not None


def digest(value, digits=64):
    return type(value) is str and re.fullmatch(f'[0-9a-f]{{{digits}}}', value) is not None


def operation_key(value):
    fields(value, ('deployment', 'owner', 'window', 'sequence'), 'invalid original operation key')
    require(identifier(value['deployment']) and identifier(value['owner'])
            and integer(value['window'], 1) and integer(value['sequence'], 1),
            'invalid original operation key')


def process(value):
    fields(value, ('pid', 'start_ticks'), 'invalid process identity')
    require(all(integer(number, 1) for number in value.values()), 'invalid process identity')


def content(value, counter, marker):
    fields(value, ('pid', 'start_ticks', 'counter', 'offset', 'file', 'nonce'), 'incomplete SDK content')
    process({name: value[name] for name in ('pid', 'start_ticks')})
    require(integer(value['counter']) and integer(value['offset'])
            and value['counter'] == counter and value['offset'] == counter
            and value['file'] == marker and digest(value['nonce']), 'SDK content or continuation mismatch')
    return value['pid'], value['start_ticks'], value['nonce']


def checkpoint_process(value, counter, marker):
    """Return the identity that survives CRIU while validating the full observation."""
    pid, _, nonce = content(value, counter, marker)
    return pid, nonce


def resource_snapshot(snapshot):
    fields(snapshot, RESOURCES, 'incomplete native resource readback')
    for name, identities in snapshot.items():
        if name in ('processes', 'vmms'):
            require(type(identities) is list, 'invalid native process set')
            for identity in identities:
                process(identity)
            identities = [(identity['pid'], identity['start_ticks']) for identity in identities]
        else:
            require(type(identities) is dict and all(identifier(key) and integer(amount, 1)
                    for key, amount in identities.items()), 'invalid native resource readback')
        require(len(identities) == len(set(identities)), 'duplicate resource readback')


def identities(value, expected):
    require(type(value) is list and len(value) == expected
            and all(identifier(identity) for identity in value) and len(set(value)) == expected,
            'incorrect public target count or duplicate target')


def operation(value, scenario):
    if scenario.result == 'rejected':
        fields(value, ('key', 'state', 'http_status', 'query_status', 'candidate_builds', 'decisions'),
               'admission refusal must be observed at the public boundary')
        operation_key(value['key'])
        require(value['state'] == 'rejected' and value['http_status'] == 429
                and value['query_status'] == 404 and integer(value['candidate_builds'], 0, 0)
                and integer(value['decisions'], 0, 0), 'coexistence rejection created original work')
        return
    fields(value, ('key', 'state', 'result_sha256', 'candidate_builds', 'decisions'),
           'incomplete public operation or native effect readback')
    operation_key(value['key'])
    require(value['state'] == scenario.result and digest(value['result_sha256'])
            and integer(value['candidate_builds']) and integer(value['decisions']),
            'public result or effect count mismatch')


def check_fault(value, scenario, key):
    fields(value, ('point', 'key', 'hits', 'durable_before', 'durable_after', 'errno', 'raw_sha256'),
           'incomplete original fault barrier')
    require(value['point'] == scenario.fault and value['key'] == key
            and integer(value['hits'], 1, 1) and digest(value['raw_sha256'])
            and type(value['durable_before']) is bool and type(value['durable_after']) is bool,
            'fault barrier must match the original operation exactly once')
    require(value['errno'] == (errno.ENOSPC if scenario.fault == 'material.write.enospc' else None),
            'fault did not observe the expected native errno')
    if scenario.fault.endswith('before-commit'):
        require(value['durable_before'] is False and value['durable_after'] is False,
                'pre-commit fault has a committed result')
    elif '.after-commit' in scenario.fault:
        require(value['durable_before'] is False and value['durable_after'] is True,
                'post-commit fault lacks durable readback')


def material_manifest(value, checkpoint, rootfs):
    fields(value, ('checkpoint', 'manifest_sha256', 'base_image_sha256', 'objects'),
           'host material inventory required')
    require(value['checkpoint'] == checkpoint and digest(value['manifest_sha256'])
            and value['base_image_sha256'] == rootfs, 'cold materials bound to another checkpoint or image')
    objects = value['objects']
    require(type(objects) is list and bool(objects), 'cold material objects missing')
    roles = set()
    identities = set()
    for item in objects:
        fields(item, ('role', 'id', 'sha256', 'bytes'), 'incomplete material object')
        require(item['role'] in ('frozen-layer', 'criu-image') and identifier(item['id'])
                and digest(item['sha256']) and integer(item['bytes'], 1), 'invalid material object')
        roles.add(item['role'])
        identities.add(item['id'])
    require(roles == {'frozen-layer', 'criu-image'} and len(identities) == len(objects),
            'distinct frozen layers and process images required')


def check_case(report, scenario, rootfs):
    fields(report, ('steps', 'resources', 'timing_ns', 'resource_samples', 'material', 'workset_mib'),
           'incomplete trial')
    workset_min = 1 if scenario.fault == 'restore.reserve.coexistence-denied' else 0
    require(integer(report['workset_mib'], workset_min, 1536), 'invalid workload resident target')
    rows = report['steps']
    require(type(rows) is list and len(rows) == len(scenario.steps), 'incomplete scenario transcript')
    for row in rows:
        fields(row, ('event', 'monotonic_ns', 'value'), 'invalid scenario event')
    require(tuple(row['event'] for row in rows) == scenario.steps, 'scenario events out of order')
    ticks = [row['monotonic_ns'] for row in rows]
    require(all(integer(tick) for tick in ticks) and ticks == sorted(ticks), 'invalid event clock')
    events = {row['event']: row['value'] for row in rows}

    b = content(events['b12'], 12, 'twelve')
    saved = events['saved']
    fields(saved, ('checkpoint', 'key', 'state'), 'original Save query required')
    operation_key(saved['key'])
    require(identifier(saved['checkpoint']) and saved['state'] == 'ready', 'B not publicly ready')
    material_manifest(report['material'], saved['checkpoint'], rootfs)
    current = events['operation']
    operation(current, scenario)
    require(saved['key'] != current['key'], 'Save and operation must have distinct keys')
    if 'c20' in events:
        c = content(events['c20'], 20, 'twenty')
        require(c == b, 'C is not the original live process')
    if 'c21' in events:
        require(content(events['c21'], 21, 'twenty') == c, 'C did not continue in the same process')
    if 'after' in events:
        expected, marker = (20, 'twenty') if scenario.batch == 'C' else (12, 'twelve')
        resumed = content(events['after'], expected, marker)
        require(resumed[2] == b[2], 'restore lost the original RAM-only nonce')
        require(content(events['first-command'], expected + 1, marker) == resumed,
                'resumed process did not continue from observed state')
    if 'children' in events:
        children = events['children']
        require(type(children) is dict, 'independent child observations required')
        identities(list(children), scenario.fork_count)
        for child in children.values():
            fields(child, ('before', 'after'), 'independent child continuation required')
            before = content(child['before'], 12, 'twelve')
            require(before[2] == b[2] and before == content(child['after'], 13, 'twelve'),
                    'child did not continue from B')
    if 'fault' in events:
        check_fault(events['fault'], scenario, current['key'])
    if 'replay' in events:
        require(events['replay'] == current and current['decisions'] == 1, 'original operation did not replay uniquely')
        if scenario.batch == 'B':
            require(current['candidate_builds'] == 1, 'reply loss created a second candidate')
    if 'writer-exit' in events:
        writer = events['writer-started']
        process(writer)
        exit_readback = events['writer-exit']
        fields(exit_readback, ('process', 'gone'), 'exact old writer exit required')
        require(exit_readback['process'] == writer and exit_readback['gone'] is True,
                'original writer still present or wrong process observed')
    if 'old-authority-denied' in events:
        require(events['old-authority-denied'] == 401, 'expected explicit stale data credential rejection')
    if 'new-reader-denied' in events:
        require(events['new-reader-denied'] in (404, 409, 410), 'expected explicit new reader rejection')
    for event in ('unloaded', 'parent-vmm-exit'):
        if event in events:
            require(type(events[event]) is dict, 'exact old VMM exit required')
            fields(events[event], ('vmm', 'gone'), 'exact old VMM exit required')
            process(events[event]['vmm'])
            require(events[event]['gone'] is True, 'old VMM is still present or unknown')
    for event in ('reader-pinned', 'reader-complete', 'reference-released', 'prior-save-readable'):
        if event in events:
            require(events[event] == saved['checkpoint'], 'old checkpoint identity changed')
    if 'delete' in events:
        require(events['delete'] == saved['checkpoint'], 'delete targeted the wrong checkpoint')
    if 'partial-cleaned' in events:
        require(integer(events['partial-cleaned'], 1, scenario.fork_count - 1),
                'partial launch and cleanup required')
    if 'branches-before' in events:
        identities(events['branches-before'], scenario.fork_count)
        require(events['branches-after'] == events['branches-before'], 'active targets changed')

    resource = report['resources']
    fields(resource, ('before', 'active', 'after'), 'before/active/after resource samples required')
    for snapshot in resource.values():
        resource_snapshot(snapshot)
    require(resource['before'] == resource['after'] and resource['before'] != resource['active'],
            'native resource leak or missing active readback')
    require(all(resource['active'][kind] for kind in RESOURCES), 'missing active resource kind')
    timings = report['timing_ns']
    require(type(timings) is dict and all(name in TIMINGS and integer(value)
            for name, value in timings.items()), 'invalid timing sample')
    required = {'request_to_safe_boundary', 'safe_boundary_to_cold_durable', 'request_to_saved'}
    if scenario.batch == 'B':
        required.add('safe_boundary_to_hot_ready')
    if 'after' in events:
        required.update(('freeze_c_to_available', 'available_to_first_command')
                        if scenario.batch == 'B' else ('available_to_first_command',))
    if 'children' in events:
        required.add('request_to_batch_ready')
    require(required <= timings.keys(), 'missing timing sample')
    samples = report['resource_samples']
    require(type(samples) is list and len(samples) >= 2, 'baseline and peak samples required')
    for sample in samples:
        fields(sample, ('monotonic_ns', 'memory_bytes', 'disk_bytes', 'written_bytes'),
               'incomplete resource sample')
        require(all(integer(value) for value in sample.values()), 'invalid resource sample')
    sample_ticks = [sample['monotonic_ns'] for sample in samples]
    require(sample_ticks == sorted(sample_ticks) and sample_ticks[0] <= ticks[0]
            and sample_ticks[-1] >= ticks[-1], 'resource samples do not cover the trial')


def verify(report, batch, selected, commit, tree, configuration, inputs):
    fields(report, ('schema', 'batch', 'candidate', 'assets', 'sdk_commit', 'shape',
                    'closeout', 'sources', 'trials'), 'incomplete receipt')
    require(integer(report['schema'], 1, 1) and report['batch'] == batch, 'wrong receipt schema or batch')
    require(digest(commit, 40) and digest(tree, 40)
            and report['candidate'] == {'commit': commit, 'tree': tree}, 'candidate mismatch')
    fields(report['assets'], ASSETS, 'incomplete asset digests')
    require(all(digest(value) for value in report['assets'].values())
            and report['assets']['configuration'] == configuration and digest(configuration)
            and report['assets']['inputs'] == inputs and digest(inputs), 'run input mismatch')
    require(report['sdk_commit'] == SDK_COMMIT
            and report['shape'] == {'memory_mib': 2048, 'disk_bytes': 10 * 1024**3},
            'SDK or guest shape mismatch')
    fields(report['sources'], SOURCES, 'separate original product evidence required')
    require(all(digest(value) for value in report['sources'].values())
            and len(set(report['sources'].values())) == len(SOURCES), 'missing distinct source evidence')
    closeout = report['closeout']
    fields(closeout, ('lease', 'released', 'raw_sha256'), 'original lease closeout required')
    require(identifier(closeout['lease']) and closeout['released'] is True
            and digest(closeout['raw_sha256']), 'deployment lease was not released')
    fields(report['trials'], selected, 'missing or extra selected scenario')
    for name in selected:
        trials = report['trials'][name]
        require(type(trials) is list and len(trials) > 0, 'at least one actual trial required')
        for trial in trials:
            try:
                check_case(trial, CASES[name], report['assets']['rootfs'])
            except ValueError as error:
                raise ValueError(f'{name}: {error}') from None


def unique_keys(pairs):
    value = dict(pairs)
    require(len(value) == len(pairs), 'duplicate JSON key')
    return value


def check_raw_sources(directory, report):
    expected = dict(report['sources'], closeout=report['closeout']['raw_sha256'])
    for name, sha256 in expected.items():
        with (directory / f'{name}.json').open('rb') as source:
            require(hashlib.file_digest(source, 'sha256').hexdigest() == sha256,
                    f'{name} raw evidence digest mismatch')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--batch', choices=('B', 'C'), required=True)
    parser.add_argument('--case', action='append', choices=CASES)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--plan', action='store_true')
    mode.add_argument('--verify', type=Path, metavar='RECEIPT')
    parser.add_argument('--raw-evidence', type=Path, metavar='DIRECTORY')
    for name in ('commit', 'tree', 'configuration-sha256', 'inputs-sha256'):
        parser.add_argument(f'--{name}')
    args = parser.parse_args(argv)
    selected = args.case or [name for name, scenario in CASES.items() if scenario.batch == args.batch]
    if len(set(selected)) != len(selected) or any(CASES[name].batch != args.batch for name in selected):
        parser.error('select distinct scenarios from the requested batch')
    if args.plan:
        print(json.dumps({
            'schema': 1, 'batch': args.batch, 'sdk_commit': SDK_COMMIT,
            'shape': {'memory_mib': 2048, 'disk_bytes': 10 * 1024**3},
            'asset_digests': ASSETS, 'evidence_sources': SOURCES, 'resource_kinds': RESOURCES,
            'timings_ns': TIMINGS, 'scenarios': {name: asdict(CASES[name]) for name in selected},
        }, indent=2))
        return 0
    if args.raw_evidence is None:
        parser.error('--verify requires --raw-evidence from the owning supervisor')
    try:
        with args.verify.open('rb') as source:
            payload = source.read(16 * 1024**2 + 1)
        require(len(payload) <= 16 * 1024**2, 'receipt exceeds readback limit')
        report = json.loads(payload, object_pairs_hook=unique_keys)
        verify(report, args.batch, selected, args.commit, args.tree,
               args.configuration_sha256, args.inputs_sha256)
        check_raw_sources(args.raw_evidence, report)
    except (OSError, UnicodeError, ValueError) as error:
        detail = str(error) if type(error) is ValueError else type(error).__name__
        print(f'receipt rejected: {detail}', file=sys.stderr)
        return 1
    print(json.dumps({'receipt_validated': True, 'batch': args.batch, 'commit': args.commit,
                      'samples': {name: len(report['trials'][name]) for name in selected}}))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
