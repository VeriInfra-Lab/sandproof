"""Public checkpoint test client for the #1178 shared operation envelope."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
from copy import deepcopy
from http.client import HTTPConnection
import json
import time
from urllib.parse import quote, urlsplit

from lifecycle_unload_scenario import PREFIX, PublicStatusMismatch
from training_checkpoint_acceptance import operation_key, require


def path_id(value):
    require(type(value) is str and 0 < len(value) <= 128 and value not in ('.', '..')
            and all(char.isascii() and (char.isalnum() or char in '-_.') for char in value),
            'invalid public path identity')
    return quote(value, safe='')


def sdk_renewal_advances(previous, successor, last_sdk_key=None):
    operation_key(successor)
    sequence = successor['sequence']
    if successor != dict(previous, window=2, sequence=sequence):
        return False
    if last_sdk_key is not None:
        operation_key(last_sdk_key)
        if last_sdk_key != dict(successor, sequence=last_sdk_key['sequence']) or sequence <= last_sdk_key['sequence']:
            return False
    return previous['window'] != 2 or sequence > previous['sequence']


def original_running(client, *, after_sdk_connect=False, last_sdk_key=None, retry_unavailable=False):
    """Refresh the same lifecycle session without allocating an explicit key."""
    previous = client.current_acceptance
    while True:
        try:
            view = client.query()
        except PublicStatusMismatch as error:
            if not retry_unavailable or (error.actual, error.expected) != (503, 200):
                raise
            time.sleep(min(.1, client.remaining()))
        else:
            break
    require(view['session'] == previous['session'] == client.session and view['phase'] == 'running'
            and view['unload_outcome'] is None, 'original checkpoint source is no longer Running')
    observed = dict(session=view['session'], key=view['operation'], accepted_version=view['current_version'])
    if observed != previous:
        key, old = observed['key'], previous['key']
        # SDK Renew uses the center allocation sequence in reserved window 2.
        # The explicit operation's sequence only orders requests in its own window.
        require(after_sdk_connect and observed['accepted_version'] == previous['accepted_version'] + 1
                and client.window != 2 and sdk_renewal_advances(old, key, last_sdk_key),
                'unexpected original checkpoint lifecycle change')
    client.check_view(view, observed)
    client.current_acceptance = observed
    return view


class CheckpointRoutes:
    """Reuse the original lifecycle window, owner credentials, and HTTP client."""

    def __init__(self, lifecycle):
        self.lifecycle = lifecycle

    def request(self, sequence, action):
        require(type(sequence) is int and sequence > 0 and self.lifecycle.window is not None,
                'explicit original window and sequence required')
        return dict(protocol_version=1, window=self.lifecycle.window, sequence=sequence,
                    action=deepcopy(action))

    def key(self, request):
        # Replays use the window from the frozen request even if a later
        # request has subsequently changed the lifecycle client's window.
        return dict(self.lifecycle.key(request['sequence']), window=request['window'])

    def path(self, request):
        action = request['action']
        path = PREFIX + '/checkpoint-operations'
        if action['kind'] == 'fork':
            source = action['source']
            if source['kind'] == 'checkpoint':
                path = PREFIX + '/checkpoints/' + path_id(source['checkpoint']) + '/branch-batches'
            else:
                path = PREFIX + '/sessions/' + path_id(
                    source['expected']['execution']['session']) + '/branch-batches'
        return path

    def submit(self, request):
        value = self.lifecycle.read_json('POST', self.path(request), key=self.lifecycle.owner_key,
                                         body=request, status=202)
        require(value == {'operation': self.key(request)}, 'acceptance changed the original key')
        return value

    def submit_without_reply(self, request, *, before_close=None):
        """Send the original request once and abandon its HTTP response."""
        address = urlsplit(self.lifecycle.base_url)
        require(address.scheme == 'http' and address.hostname == '127.0.0.1' and address.port,
                'original isolated public listener required')
        connection = HTTPConnection(address.hostname, address.port, timeout=min(30, self.lifecycle.remaining()))
        try:
            connection.request('POST', self.path(request), body=json.dumps(request).encode(),
                               headers={'X-API-Key': self.lifecycle.owner_key,
                                        'Content-Type': 'application/json', 'Connection': 'close'})
            if before_close is not None:
                return before_close()
        finally:
            connection.close()

    def query_path(self, request):
        key = self.key(request)
        return f"{PREFIX}/operations/{key['window']}/{key['sequence']}"

    def wait(self, request, *, awaiting_acceptance=False, first_reconciling=None, until_accepted=False):
        key = self.key(request)
        while True:
            try:
                value = self.lifecycle.read_json(
                    'GET', self.query_path(request),
                    key=self.lifecycle.owner_key)
            except PublicStatusMismatch as error:
                # A 500 leaves the result unknown. Query the same key only.
                if error.actual != 500 and not (awaiting_acceptance and error.actual == 404):
                    raise
            else:
                awaiting_acceptance = False
                require(value['operation'] == key, 'query changed the original key')
                state = value['outcome']['state']
                if state in ('ready', 'failed'):
                    return value
                require(state in ('pending', 'reconciling', 'cleaning_up'), 'unknown operation state')
                if until_accepted:
                    return value
                if state == 'reconciling' and first_reconciling is not None:
                    first_reconciling(value)
                    first_reconciling = None
            time.sleep(min(0.05, self.lifecycle.remaining()))

    def completion(self, request, expected_kind):
        value = self.wait(request)
        outcome = value['outcome']
        require(outcome['state'] == 'ready' and outcome['completion']['kind'] == expected_kind,
                'public operation did not return the requested completion')
        return outcome['completion']


def capture_and_advance(routes, workload, sandbox, expected, sequence, *, workset_mib=0):
    """Prepare the B -> C prefix using only the public writes and SDK calls."""
    workload.start(sandbox, workset_mib=workset_mib)
    b = workload.observe(sandbox)
    request = routes.request(sequence, dict(kind='checkpoint', expected=expected, retention_ms=None))
    routes.submit(request)
    saved = routes.completion(request, 'saved')['checkpoint']
    require(saved['captured'] == expected['execution'] and saved['save_method'] == 'physical',
            'Save did not publish the exact physical source')
    c = workload.advance_to_c(sandbox)
    return b, dict(checkpoint=saved['checkpoint'], key=routes.key(request), state='ready'), c


def restore_from_b(routes, workload, reconnect, expected, checkpoint, sequence):
    """Use the new public execution only after observing original operation success."""
    request = routes.request(sequence, dict(kind='restore', expected=expected, checkpoint=checkpoint))
    routes.submit(request)
    current = routes.completion(request, 'restored')['current']
    old, new = expected['execution'], current['execution']
    require(new['target'] == old['target'] and new['session'] == old['session']
            and new['generation'] > old['generation'] and current['version'] > expected['version'],
            'restore did not replace the original logical target execution')
    sandbox = reconnect(new['target'])
    return request, current, workload.observe(sandbox), workload.observe(sandbox, 1)


def fork_from_b(routes, workload, reconnect, checkpoint, count, sequence):
    """Read actual independent children in public result order."""
    request = routes.request(sequence, dict(kind='fork', count=count,
        source=dict(kind='checkpoint', checkpoint=checkpoint)))
    routes.submit(request)
    branches = routes.completion(request, 'forked')['branches']
    targets = [branch['execution']['target'] for branch in branches]
    require(len(targets) == count and all(target['kind'] == 'branch' for target in targets)
            and len({target['branch'] for target in targets}) == count,
            'fork did not return the requested distinct branch targets')
    children = {}
    for target in targets:
        sandbox = reconnect(target)
        children[target['branch']] = dict(before=workload.observe(sandbox),
                                          after=workload.observe(sandbox, 1))
    return request, branches, children
