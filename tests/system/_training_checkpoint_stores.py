"""Independent Redis and SQLite readback for production checkpoint acceptance."""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import stat
import time

from _training_checkpoint_routes import path_id
from lifecycle_unload_runtime import remaining
from tools.check_kvm_host import trusted_path
from tools.ci_e2e_prepare import bounded_json_command
from tools.system_acceptance import private_path
from training_checkpoint_acceptance import integer, require


def fingerprint(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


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
