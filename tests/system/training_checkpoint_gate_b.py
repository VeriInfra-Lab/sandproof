"""Exercise production Restore/Fork on one supervisor-owned protected deployment."""
import argparse
from contextlib import closing
from copy import deepcopy
import hashlib
from http.client import HTTPException
import importlib.metadata
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import subprocess
import sys
import time
from urllib.error import URLError

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _training_checkpoint_routes import CheckpointRoutes, path_id
from _training_checkpoint_workload import CheckpointWorkload
from lifecycle_unload_runtime import checked_file, original_json, original_process, remaining
from lifecycle_unload_scenario import PREFIX, PublicStatusMismatch, PublicUnloadScenario, failure_details
from tools.check_kvm_host import trusted_path
from tools.ci_e2e_prepare import bounded_json_command
from tools.system_acceptance import json_file, private_path, write_once
from training_checkpoint_acceptance import CASES, SDK_COMMIT, check_fault, content, integer, operation_key, require
from training_checkpoint_gate_a import adoption

SUPERVISOR = Path('/var/lib/sandproof-ci/supervisor')
SCENARIOS = ('session-restore', 'selection-abort', 'selection-reply-loss', 'coexistence-budget',
             'historical-fork-1', 'historical-fork-2', 'historical-fork-4',
             'fork-client-cancel', 'fork-partial-start')


def fingerprint(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def checkpoint_view(client, checkpoint):
    return client.read_json('GET', PREFIX + '/checkpoints/' + path_id(checkpoint), key=client.owner_key)


def sdk_commit():
    sdk = importlib.metadata.distribution('e2b')
    require(sdk.version == '2.51.0' and
            json.loads(sdk.read_text('direct_url.json'))['vcs_info']['commit_id'] == SDK_COMMIT,
            'original pinned SDK required')


def lease(ident):
    require(type(ident) is str and re.fullmatch('[0-9a-f]{64}', ident), 'invalid original HostLease ID')
    for marker in ('paused', 'exclusive-host'):
        require(json_file(private_path(SUPERVISOR / marker)) == {'e2e': ident},
                'original live exclusive HostLease required')


def seal_profile(runtime, client, deadline, destination, *, candidate, redis_cli, redis_cli_sha256):
    """Project the owning supervisor's actual staged roles into a private input."""
    live = client.wait_running()
    incarnation = runtime.original_create(client, live, deadline)
    observed = runtime.record_running(client.session, deadline)
    host = runtime.services.host_configs[0]
    material = host['checkpoint_save']
    redis = runtime.services.center_config['redis']
    profile = dict(candidate=candidate, lease=runtime.lease.identity, api_url=runtime.services.sdk_url,
        owner_key=client.owner_key, create=client.create_acceptance, source=observed['source'],
        expected=dict(version=live['current_version'], execution=dict(
            target=dict(kind='original', session=client.session), session=client.session,
            incarnation=incarnation, generation=1)),
        node=host['inbox']['node'], database=runtime.services.native_pools[0]['database'],
        material_root=material['root'], workload=runtime.scope_profile['workload'],
        material_policy=dict(scope=material['scope'], template=material['template'], tool=material['tool'],
                             storage_bytes=runtime.scope_profile['storage_bytes']),
        redis=dict(address=redis['address'], password=redis['password'], max_block_bytes=redis['max_block_bytes'],
                   cli=str(redis_cli), cli_sha256=redis_cli_sha256))
    private_path(destination.parent, directory=True)
    write_once(destination, profile)
    return bytes(checked_file(destination, 65536)['sha256']).hex()


class Stores:
    """Read the protected Redis business block and host SQLite transactions."""
    def __init__(self, profile, deadline):
        self.deadline = deadline
        self.database = private_path(profile['database'])
        self.node = profile['node']
        meta = self.database.lstat()
        self.identity = meta.st_dev, meta.st_ino
        redis = profile['redis']
        address, port = redis['address'].rsplit(':', 1)
        require(address == '127.0.0.1' and port.isdecimal() and 0 < int(port) < 65536,
                'original dedicated Redis listener required')
        cli = trusted_path(Path(redis['cli']))
        with cli.open('rb') as stream:
            meta = os.fstat(stream.fileno())
            require(stat.S_ISREG(meta.st_mode) and 0 < meta.st_size <= 16 * 1024**2
                    and os.path.samestat(meta, cli.lstat())
                    and hashlib.file_digest(stream, 'sha256').hexdigest() == redis['cli_sha256'],
                    'Redis readback binary differs from the approved original')
        self.command = [str(cli), '-h', address, '-p', port, '--raw', 'GET',
                        'sandproof:authority:' + path_id(profile['create']['key']['deployment'])]
        self.env = {'PATH': '/usr/bin:/bin', 'LANG': 'C', 'REDISCLI_AUTH': redis['password']}
        self.limit = min(redis['max_block_bytes'], 16 * 1024**2)

    def state(self):
        value = bounded_json_command(self.command, self.env, timeout=min(10, remaining(self.deadline)),
                                     max_bytes=self.limit)
        return value['metadata']['checkpoints']

    def matching(self, key):
        return [row for row in self.state()['records'] if row['plan']['operation'] == key]

    def center(self, key, request, view):
        matches = self.matching(key)
        if view is None:
            require(not matches, 'refused operation entered the independent Redis ledger')
            return dict(matching=0)
        [row] = matches
        plan, progress = row['plan'], row['progress']
        require(plan['request'] == request and plan['host'] == self.node and progress['state'] == 'finished'
                and progress['result_expires_at_ms'] == view['result_expires_at_ms'],
                'Redis does not hold the original terminal request/result')
        outcome = view['outcome']
        evidence = dict(matching=1, plan_sha256=fingerprint(plan), progress_sha256=fingerprint(progress))
        if outcome['state'] == 'failed':
            require(progress['disposition']['kind'] == 'cleaned'
                    and progress['disposition']['reason'] == outcome['reason'],
                    'Redis failure precedes original confirmed cleanup')
        else:
            completion = outcome['completion']
            require(progress['disposition']['kind'] == {
                'saved': 'adopted', 'restored': 'activated', 'forked': 'fork_routed',
            }[completion['kind']], 'Redis publication differs from original effect')
            if completion['kind'] == 'restored':
                require(plan['allocation']['execution'] == completion['current']['execution'],
                        'Redis selected another replacement execution')
                [candidate] = progress['disposition']['candidates']
                require(candidate['execution'] == completion['current']['execution'], 'wrong restored candidate receipt')
                evidence['prepared'] = [bytes(candidate['prepared']).hex()]
            elif completion['kind'] == 'forked':
                placement = plan['allocation']['placement']
                candidates = [route['candidate'] for route in progress['disposition']['routes']]
                require(placement['branches'] == [branch['execution'] for branch in completion['branches']]
                        == [candidate['execution'] for candidate in candidates]
                        and len({candidate['port'] for candidate in candidates}) == len(candidates)
                        and all(integer(candidate['port'], 1, 65535) for candidate in candidates),
                        'Redis published a different ordered branch batch')
                evidence['prepared'] = [bytes(candidate['prepared']).hex() for candidate in candidates]
        return evidence

    def finish_source(self, key, execution):
        while True:
            [row] = self.matching(key)
            if seen := row.get('source_release'):
                require(seen['operation'] == key and seen['execution'] == execution
                        and len(seen['evidence']) == 32 and any(seen['evidence']),
                        'host retirement names a different original source')
                return dict(evidence_sha256=bytes(seen['evidence']).hex())
            time.sleep(min(.05, remaining(self.deadline)))

    def finish_branches(self, key):
        while True:
            [row] = self.matching(key)
            if row.get('historical_executions') == 0:
                return dict(historical_executions=0)
            time.sleep(min(.05, remaining(self.deadline)))

    def host(self, observe):
        with closing(sqlite3.connect(self.database.as_uri() + '?mode=ro', uri=True,
                                     timeout=min(2, remaining(self.deadline)))) as conn:
            conn.execute('BEGIN')
            value = observe(conn)
        meta = self.database.lstat()
        require((meta.st_dev, meta.st_ino) == self.identity, 'original host database changed')
        return value

    def read_work(self, checkpoint, manifest, key, maximum):
        def read(conn):
            rows = conn.execute(
                'SELECT r.operation,r.binding,r.finished,p.binding,p.evidence '
                'FROM host_checkpoint_material_reader r LEFT JOIN host_checkpoint_preparation p '
                'ON r.operation=p.operation WHERE r.checkpoint=? LIMIT 65', (checkpoint,)).fetchall()
            require(len(rows) < 65, 'unexpected history for an isolated single trial')
            matches = [row for row in rows if json.loads(row[0]) == key]
            if maximum == 0:
                require(not matches, 'refused operation allocated host work')
                return dict(readers=0, plans=[])
            if not matches:
                return None
            [(original, binding, finished, prep, evidence)] = matches
            current = json.loads(binding)
            require(current['operation'] == json.loads(original) == key and current['node'] == self.node
                    and current['material']['checkpoint'] == checkpoint
                    and bytes(current['material']['manifest']).hex() == manifest,
                    'host reader names a different node, request or adopted B')
            if finished == 0:
                return None
            require(finished == 1, 'unexpected original reader state')
            item = dict(readers=1, reader_binding_sha256=hashlib.sha256(binding).hexdigest(), plans=[])
            if prep is not None:
                work = json.loads(prep)[0]
                plans = work['candidate_plans']
                require(work['reader']['operation'] == key and len(plans) == maximum
                        and len({bytes(value) for value in plans}) == maximum
                        and all(len(value) == 32 and any(value) for value in plans)
                        and len(evidence) == 32 * maximum,
                        'duplicate, unexpected or foreign host preparation')
                item.update(plans=[bytes(value).hex() for value in plans],
                            evidence=[evidence[i:i + 32].hex() for i in range(0, len(evidence), 32)],
                            completed=sum(any(evidence[i:i + 32]) for i in range(0, len(evidence), 32)))
            return item
        while (value := self.host(read)) is None:
            time.sleep(min(.05, remaining(self.deadline)))
        return value


class FaultWitness:
    """The owning supervisor arms and reads back its original producer barrier."""
    def __init__(self, root, deadline, case):
        self.root = private_path(root, directory=True)
        self.deadline = deadline
        self.scenario = CASES[case]

    def read(self, name):
        path = self.root / name
        while True:
            try:
                return original_json(private_path(path), 65536)
            except FileNotFoundError:
                time.sleep(min(.05, remaining(self.deadline)))

    def arm(self, key):
        expected = dict(key=key, point=self.scenario.fault)
        write_once(self.root / 'intent.json', expected)
        require(self.read('armed.json') == expected, 'supervisor armed a different operation or barrier')

    def finish(self, key):
        value = self.read('hit.json')
        check_fault(value, self.scenario, key)
        raw = checked_file(private_path(self.root / 'producer.json'), 65536)
        require(bytes(raw['sha256']).hex() == value['raw_sha256'], 'original producer receipt changed')
        return value


def attach(profile, deadline):
    accepted, expected = profile['create'], profile['expected']
    key = accepted['key']
    operation_key(key)
    client = PublicUnloadScenario(profile['api_url'], profile['owner_key'], None,
                                  key['deployment'], deadline, owner=key['owner'])
    client.session, client.window, client.sequence = accepted['session'], key['window'], key['sequence']
    client.create_acceptance = client.current_acceptance = accepted
    live = client.query()
    client.check_view(live, accepted)
    require(live['phase'] == 'running' and expected['version'] == live['current_version']
            and expected['execution']['session'] == client.session
            and expected['execution']['target'] == dict(kind='original', session=client.session)
            and expected['execution']['generation'] == 1
            and original_process(profile['source']), 'original protected Create execution required')
    return client


def submit(routes, client, action, output, label, *, detached=False, fault=None, status=202, on_accepted=None):
    client.sequence += 1
    request = routes.request(client.sequence, action)
    key = routes.key(request)
    write_once(output / (label + '-request.json'), dict(key=key, request=request))
    if fault:
        fault.arm(key)
    if detached:
        routes.submit_without_reply(request)
    elif status == 202:
        try:
            routes.submit(request)
        except PublicStatusMismatch as error:
            if error.actual != 500:
                raise
            detached = True
        except (OSError, URLError, HTTPException):
            detached = True
    else:
        require(client.call('POST', routes.path(request), key=client.owner_key, body=request)[0] == status,
                'unexpected original admission status')
        require(client.call('GET', routes.query_path(request), key=client.owner_key)[0] == 404,
                'refused request has a public operation')
        return request, None
    if on_accepted:
        on_accepted(key)
    view = routes.wait(request, awaiting_acceptance=detached)
    write_once(output / (label + '-view.json'), view)
    return request, view


def replay(routes, client, request, view):
    require(routes.submit(request) == {'operation': routes.key(request)} and routes.wait(request) == view,
            'exact replay changed the original result')
    changed = deepcopy(request)
    if request['action']['kind'] == 'fork':
        changed['action']['count'] = 1 if changed['action']['count'] != 1 else 2
    else:
        changed['action']['expected']['version'] += 1
    require(client.call('POST', routes.path(changed), key=client.owner_key, body=changed)[0] == 409,
            'altered same-key replay was accepted')
    require(routes.wait(request) == view, 'altered replay changed original result')


def independent_branches(workload, client, branches, count, nonce):
    require(len(branches) == count, 'public result did not contain all children')
    ids = [item['execution']['target']['branch'] for item in branches]
    require(len(set(ids)) == count and all(item['execution']['target']['kind'] == 'branch'
                                         for item in branches), 'duplicate or invalid branch targets')
    connected = {ident: client.sdk_branch(ident) for ident in ids}
    witnesses = {}
    for ordinal, (ident, sdk) in enumerate(connected.items()):
        before, after = workload.observe(sdk), workload.observe(sdk, 1)
        require(content(before, 12, 'twelve') == content(after, 13, 'twelve')
                and before['nonce'] == nonce, 'branch is not the original saved B')
        marker = f'branch-{ordinal}'
        sdk.files.write(str(workload.root / 'marker'), marker, request_timeout=15)
        witnesses[ident] = dict(before=before, after=after, marker=marker)
    for ident, sdk in connected.items():
        row = witnesses[ident]
        require(content(workload.observe(sdk), 13, row['marker']) == content(row['after'], 13, 'twelve'),
                'another branch changed this branch state')
    return witnesses


def require_sdk_closed(client, ident):
    require(client.call('GET', '/sandboxes/' + path_id(ident), key=client.owner_key)[0] == 404,
            'retired or unpublished branch became reachable')


def observe_hidden_batch(client, fault, checkpoint, count, key):
    during = fault.read('during.json')
    require(during['key'] == key and during['checkpoint'] == checkpoint
            and len(during['branches']) == count and len(set(during['branches'])) == count,
            'partial barrier names another original batch')
    for ident in during['branches']:
        require_sdk_closed(client, ident)
    write_once(fault.root/'observed-hidden.json', during)
    return during


def close_branches(client, workload, branches, output):
    import httpx

    for ordinal, branch in enumerate(branches):
        ident = branch['execution']['target']['branch']
        sdk = client.sdk_branch(ident)
        require(sdk.kill() is True, 'exact branch SDK revocation was not accepted')
        require_sdk_closed(client, ident)
        with httpx.Client(base_url=client.base_url, trust_env=False, timeout=min(10, client.remaining())) as http:
            response = http.get('/files', params={'path': str(workload.root / 'marker')},
                                headers={'X-Access-Token': sdk._envd_access_token})
        require(response.status_code == 401, 'revoked branch credential retained data access')
        for remaining_branch in branches[ordinal + 1:]:
            client.sdk_branch(remaining_branch['execution']['target']['branch'])
        write_once(output / f'close-{ordinal}.json', dict(branch=ident, sdk_hidden=404, old_token=401))


def exercise(profile, case, deadline, output, report, fault_dir):
    client = attach(profile, deadline)
    stores = Stores(profile, deadline)
    tables = stores.host(lambda conn: {row[0] for row in conn.execute(
        "SELECT name FROM sqlite_master WHERE name IN ('host_checkpoint_material',"
        "'host_checkpoint_material_reader','host_checkpoint_preparation')")})
    require(len(tables) == 3, 'original host checkpoint preparation schema required')
    routes = CheckpointRoutes(client)
    workload = CheckpointWorkload('/work', name=profile['workload'])
    expected = profile['expected']
    fork = case.startswith(('historical-fork-', 'fork-'))
    count = int(case.rsplit('-', 1)[1]) if case.startswith('historical-fork-') else (4 if case == 'fork-partial-start' else 2)
    denied = case == 'coexistence-budget'
    limits = stores.state()['limits']
    capacity = limits['max_executions_per_owner']
    require(capacity == 1 if denied else capacity >= (count + 1 if fork else 2),
            'same-deployment execution budget does not match the selected case')
    report['execution_budget'] = capacity
    with_fault = case in ('selection-abort', 'selection-reply-loss', 'fork-partial-start', 'coexistence-budget')
    require(with_fault == (fault_dir is not None), 'exact scenario requires its original supervisor witness')
    fault = FaultWitness(fault_dir, deadline, case) if with_fault else None

    report['phase'] = 'original-save'
    source = client.sdk()
    b = workload.observe(source)
    content(b, 12, 'twelve')
    write_once(output/'source-b.json', b)
    saved_request, saved_view = submit(routes, client, dict(kind='checkpoint', expected=expected, retention_ms=None),
                                      output, 'save')
    saved = saved_view['outcome']['completion']['checkpoint']
    require(saved_view['outcome']['completion']['kind'] == 'saved'
            and saved['captured'] == expected['execution'] and saved['save_method'] == 'physical'
            and checkpoint_view(client, saved['checkpoint']) == saved, 'original B not publicly durable')
    save_key = routes.key(saved_request)
    report['save'] = stores.center(save_key, saved_request, saved_view)
    report['material'] = stores.host(lambda conn: adoption(
        conn, Path(profile['material_root']), save_key, saved_request, saved, profile['material_policy']))
    c = workload.advance_to_c(source)
    require(content(c, 20, 'twenty') == content(b, 12, 'twelve'), 'original C was replaced before the scenario')
    write_once(output/'source-c.json', c)
    cid = saved['checkpoint']
    action = (dict(kind='fork', source=dict(kind='checkpoint', checkpoint=cid), count=count) if fork
              else dict(kind='restore', expected=expected, checkpoint=cid))
    report['phase'] = 'original-effect'
    def observe_partial(key):
        report['partial_unpublished'] = observe_hidden_batch(client, fault, cid, count, key)

    request, view = submit(routes, client, action, output, 'effect', detached=case == 'fork-client-cancel',
                           fault=fault, status=429 if denied else 202,
                           on_accepted=observe_partial if case == 'fork-partial-start' else None)
    key = routes.key(request)
    report['effect_key'] = key
    report['redis'] = stores.center(key, request, view)
    report['host'] = stores.read_work(cid, report['material']['manifest_sha256'], key,
                                      0 if denied else (count if fork else 1))
    if fault:
        report['fault'] = fault.finish(key)

    report['phase'] = 'original-result'
    if denied or case in ('selection-abort', 'fork-partial-start'):
        if not denied:
            require(view['outcome'] == dict(state='failed', reason='fork_failed' if fork else 'restore_failed'),
                    'terminal operation did not report the intended failure')
        if case == 'fork-partial-start':
            proof = fault.read('cleanup.json')
            require(proof['key'] == key and proof['checkpoint'] == cid
                    and proof['branches'] == report['partial_unpublished']['branches']
                    and integer(proof['started'], 1, count - 1)
                    and integer(proof['cleaned'], proof['started'], proof['started']),
                    'original partial launch and exact cleanup were not established')
            for ident in proof['branches']:
                require_sdk_closed(client, ident)
            report['partial'] = proof
        require(original_process(profile['source'])
                and content(workload.observe(source, 1), 21, 'twenty') == content(c, 20, 'twenty'),
                'failure did not preserve original C')
    elif fork:
        require(view['outcome']['state'] == 'ready' and view['outcome']['completion']['kind'] == 'forked',
                'fork did not publish its original ordered batch')
        branches = view['outcome']['completion']['branches']
        require(report['host']['completed'] == count and report['host']['evidence'] == report['redis']['prepared'],
                'public batch lacks the same ordered host preparations')
        children = independent_branches(workload, client, branches, count, b['nonce'])
        write_once(output/'children.json', children)
        require(original_process(profile['source'])
                and content(workload.observe(source, 1), 21, 'twenty') == content(c, 20, 'twenty'),
                'historical fork changed the live source')
        replay(routes, client, request, view)
        close_branches(client, workload, branches, output)
        report['branch_settlement'] = stores.finish_branches(key)
    else:
        require(view['outcome']['state'] == 'ready' and view['outcome']['completion']['kind'] == 'restored',
                'restore did not publish the replacement')
        current = view['outcome']['completion']['current']
        old, new = expected['execution'], current['execution']
        require(new['session'] == old['session'] and new['target'] == old['target']
                and new['generation'] > old['generation'] and current['version'] > expected['version']
                and report['host']['completed'] == 1
                and report['host']['evidence'] == report['redis']['prepared'],
                'restore changed the logical target or lacked the same host preparation')
        report['source_retirement'] = stores.finish_source(key, old)
        old_token = client.data_token
        restored = client.sdk()
        require(client.data_token != old_token, 'original SDK credential was reused')
        client.assert_previous_tokens_closed()
        after, first = workload.observe(restored), workload.observe(restored, 1)
        require(content(after, 12, 'twelve') == content(first, 13, 'twelve') and after['nonce'] == b['nonce'],
                'replacement did not restore B RAM/file/FD')
        write_once(output/'restored.json', dict(after=after, first=first))
    if view is not None and not (fork and view['outcome']['state'] == 'ready'):
        replay(routes, client, request, view)
    require(checkpoint_view(client, cid) == saved, 'original B became unreadable or changed')
    report.update(phase='complete', complete=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--case', choices=SCENARIOS, required=True)
    parser.add_argument('--plan', action='store_true')
    for name in ('profile', 'output', 'fault-directory'):
        parser.add_argument('--' + name, type=Path)
    parser.add_argument('--profile-sha256')
    parser.add_argument('--timeout', type=int, default=600)
    args = parser.parse_args(argv)
    if args.plan:
        print(json.dumps(dict(case=args.case, source='registered Create', source_state='12→Save→20',
            redis=True, host_sqlite=True, sdk=SDK_COMMIT,
            fault=CASES[args.case].fault if args.case in CASES else None), indent=2))
        return 0
    if not (args.profile and args.profile_sha256 and args.output and 0 < args.timeout <= 3600):
        parser.error('approved protected deployment profile, output and finite timeout required')
    require(os.geteuid() == 0, 'original protected deployment operator required')
    sdk_commit()
    profile = original_json(private_path(args.profile), 65536, expected_sha256=args.profile_sha256)
    git = ['git', '--no-optional-locks', '-c', f'safe.directory={Path(__file__).resolve().parents[2]}',
           '-C', str(Path(__file__).resolve().parents[2])]
    ids = subprocess.check_output([*git, 'rev-parse', 'HEAD', 'HEAD^{tree}'], text=True, timeout=10).splitlines()
    require(profile['candidate'] == dict(commit=ids[0], tree=ids[1])
            and not subprocess.check_output([*git, 'status', '--porcelain'], timeout=10),
            'original clean integrated candidate required')
    lease(profile['lease'])
    output = private_path(args.output, directory=True)
    require(not any(output.iterdir()), 'fresh evidence output required')
    report = dict(case=args.case, profile_sha256=args.profile_sha256, sdk_commit=SDK_COMMIT,
                  candidate=profile['candidate'], phase='admission', complete=False)
    try:
        exercise(profile, args.case, time.monotonic() + args.timeout, output, report, args.fault_directory)
        lease(profile['lease'])
    except Exception as error:
        report.update(complete=False, failure=dict(error=type(error).__name__,
                      **failure_details(error, None, report['phase'])))
    write_once(output/'gate-b-result.json', report)
    return 0 if report['complete'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
