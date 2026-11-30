"""Observe two already-open SDK command streams through the original gateway."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

import copy
import secrets
import time

from lifecycle_command_disconnect import CommandDisconnectProbe
from lifecycle_unload_data_drain import InflightDataDrain
from lifecycle_unload_runtime import open_original_candidate_pidfd, original_json, pidfd_exited, remaining
from tools.template_build_guest import equal



def interrupted_stream(error):
    """Classify the pinned SDK's closure without counting a deadline as exit."""
    from connectrpc.code import Code
    from connectrpc.errors import ConnectError
    from e2b.envd.rpc import is_transport_failure
    from e2b.exceptions import TimeoutException

    chain = []
    pending = [error]
    while pending:
        cause = pending.pop()
        if cause is None or any(cause is original for original in chain):
            continue
        chain.append(cause)
        pending.extend((cause.__context__, cause.__cause__))
    codes = {cause.code for cause in chain if isinstance(cause, ConnectError)}
    diagnostic = dict(sdk_error=type(error).__name__, rpc_codes=sorted(code.value for code in codes))
    if Code.DEADLINE_EXCEEDED in codes or any(isinstance(cause, TimeoutError) for cause in chain):
        return None, diagnostic
    if any(is_transport_failure(cause) for cause in chain):
        return 'transport-closed', diagnostic
    if isinstance(error, TimeoutException) and codes & {Code.CANCELED, Code.UNAVAILABLE}:
        return 'sdk-reported-interruption', diagnostic
    return None, diagnostic

class OriginalCommandStream:
    def __init__(self, runtime, client, running, deadline, report):
        self.client, self.deadline, self.report = client, deadline, report
        self.observer = CommandDisconnectProbe(runtime, client)
        self.running = running
        self.sdk = self.owned = self.events = self.pidfd = None

    def open(self):
        previous = self.client.data_token
        self.sdk = self.client.sdk()  # Pinned SDK, no auto retry or lifetime renewal.
        if self.client.data_token != previous:
            raise ValueError('original execution authorization changed before Connect')
        self.client.assert_previous_tokens_closed()
        self.owned, self.marker, self.route, _ = self.observer._connect(
            self.running, self.sdk, stream_timeout=remaining(self.deadline) + 5)
        self.events = iter(self.owned['handle'])
        self.pidfd = open_original_candidate_pidfd(self.route['process'])
        self.observer.pidfds.append(self.pidfd)
        self.require_live()
        binding = self.running['context']['binding']
        self.report.update(session=self.client.session, owner=binding['owner'],
            generation=binding['generation'], vm=binding['vm'], guest_pid=self.owned['handle'].pid,
            route=self.route, open_monotonic=time.monotonic(), connect_attempts=1, sdk_retries=0)

    def require_live(self):
        remaining(self.deadline)
        if pidfd_exited(self.pidfd) or not equal(original_json(self.marker, 16384), self.route):
            raise ValueError('the original command relay exited or changed')

    def progress(self, label):
        self.require_live()
        nonce = secrets.token_hex(16)
        started = time.monotonic()
        witness = self.client.witness_command(self.sdk, 'emit:' + nonce)
        if not equal(witness, self.observer.guest):
            raise ValueError('challenge reached a different guest execution')
        expected = 'sandproof-stream:' + nonce + '\n'
        received = ''
        while received != expected:
            stdout, stderr, pty = next(self.events)
            if not stdout or stderr or pty:
                raise ValueError('original stream emitted unexpected output')
            received += stdout
            if not expected.startswith(received):
                raise ValueError('original stream did not return the fresh challenge in order')
        self.require_live()
        self.report.setdefault('progress', []).append(dict(stage=label, challenge=nonce,
            sent_monotonic=started, received_monotonic=time.monotonic()))

    def observe_revoked(self):
        remaining(self.deadline)
        if not pidfd_exited(self.pidfd):
            raise ValueError('original target relay must exit before reading its stream closure')
        try:
            next(self.events)
        except StopIteration:
            # The pinned SDK also ends iteration on a genuine guest End.
            # Require its specific missing-End result on this same handle.
            try:
                self.owned['handle'].wait()
            except Exception as error:
                if type(error) is not Exception or str(error) != 'Command ended without an end event':
                    raise
            else:
                raise ValueError('target command finished normally instead of losing its stream')
            outcome = 'closed-without-guest-end'
        except Exception as error:
            outcome, diagnostic = interrupted_stream(error)
            self.report['stream_error'] = diagnostic
            remaining(self.deadline)
            if outcome is None:
                raise
        else:
            raise ValueError('target stream produced output after its original relay exited')
        remaining(self.deadline)
        self.report.update(original_relay_kernel_exit=True, stream_outcome=outcome,
                           stream_ended_monotonic=time.monotonic())

    def close(self):
        if self.events is not None:
            self.events.close()
        return self.observer.close()


class UnloadConnections:
    def __init__(self, runtime, client, target_running, control, peer_running, report):
        self.report = report
        self.target_end = target_running['lifetime']['end_at_ms']
        self.peer_end = peer_running['lifetime']['end_at_ms']
        self.runtime = runtime
        self.drain = None
        self.deadline = None
        self.target = OriginalCommandStream(runtime, client, target_running, self.deadline,
                                            report.setdefault('target', {}))
        self.peer = OriginalCommandStream(runtime, control, peer_running, self.deadline,
                                          report.setdefault('peer', {}))
        self.report.update(target_end_at_ms=self.target_end, peer_end_at_ms=self.peer_end,
            stream_timeout_grace_seconds=5,
            controls='no renew, Destroy, manager restart or client close during observation')

    def _before_expiry(self, stage):
        remaining(self.deadline)
        now_ms = time.time_ns() // 1_000_000
        if now_ms >= min(self.target_end, self.peer_end):
            raise ValueError('original lifecycle deadline reached during the observation window')
        children = self.runtime.services.processes.children
        if any(children.get(name) is not process or process.poll() is not None
               for name, process in self.managers.items()):
            raise ValueError('original manager exited or was replaced during observation')
        self.report.setdefault('lifetime_checks', []).append(dict(stage=stage, observed_at_ms=now_ms))

    def observe(self, running, peer_running):
        client, control = self.target.client, self.peer.client
        report = self.report
        gate = self.runtime.arm_data_drain(client.deadline)
        self.drain = InflightDataDrain(client, self.target.running,
            self.runtime.services.native_pools[0], self.runtime.services.host_configs[0],
            gate, self.runtime.lease.identity)
        self.drain.report = dict(completed=False, relay_control=self.drain._relay_control)
        # A planned Host audit also restarts it and would discard the arm.
        # Keep these exact manager instances from before Connect through exit.
        children = self.runtime.services.processes.children
        self.managers = {name: children[name] for name in ('host-0', 'center', 'redis')}
        report['manager_pids'] = {name: process.pid for name, process in self.managers.items()}
        self.deadline = min(client.deadline, time.monotonic() + 30)
        self.target.deadline = self.peer.deadline = self.deadline
        report['observation_deadline_monotonic'] = self.deadline
        self._before_expiry('before-connect')
        if min(self.target_end, self.peer_end) <= time.time_ns() // 1_000_000 + 30_000:
            raise ValueError('both original lifetimes must cover the complete observation budget')
        self.target.open()
        self.peer.open()
        if (self.target.route['process'] == self.peer.route['process']
                or self.target.report['owner'] == self.peer.report['owner']
                or client.session == control.session):
            raise ValueError('two independent sessions and relay processes required')
        for stream in (self.target, self.peer):
            stream.progress('before-replay')

        # #976's exact historical acceptance and unchanged view, observed
        # here with a fresh challenge on each already-open stream.
        original = copy.deepcopy(client.unload_request)
        original_reply = copy.deepcopy(client.unload_acceptance)
        if not original_reply['accepted_version'] < running['current_version']:
            raise ValueError('an older retained Unload and a newer Running view are required')
        path = client.path() + '/unload'
        report['historical'] = dict(request=original, original_acceptance=original_reply,
            sent_monotonic=time.monotonic())
        client.step('replay-unload-with-original-streams', 202)
        replay = client.read_json('POST', path, key=client.owner_key, body=original, status=202)
        report['historical'].update(reply=replay, http_status=202, replied_monotonic=time.monotonic())
        if not equal(replay, original_reply) or not equal(client.query(), running):
            raise ValueError('historical replay changed its acceptance or the current Running view')
        for stream in (self.target, self.peer):
            stream.progress('after-replay')
        self._before_expiry('after-replay')

        changed = dict(original, expected_version=running['current_version'])
        client.step('altered-replay-with-original-streams', 409)
        status, _ = client.call('POST', path, key=client.owner_key, body=changed)
        report['altered'] = dict(request=changed, http_status=status,
                                 replied_monotonic=time.monotonic())
        if status != 409 or not equal(client.query(), running):
            raise ValueError('altered same-key replay did not preserve the current Running view')
        for stream in (self.target, self.peer):
            stream.progress('after-altered-replay')

        self._before_expiry('before-current-unload')
        self.drain.marker, self.drain.route = self.target.marker, self.target.route
        self.drain._hold_original_route()
        report['current'] = dict(sent_monotonic=time.monotonic())
        try:
            accepted = client.unload(running)
        finally:
            report['current']['request'] = copy.deepcopy(client.unload_request)
        report['current'].update(acceptance=accepted, http_status=202,
                                 replied_monotonic=time.monotonic())
        if (equal(accepted['key'], original_reply['key'])
                or accepted['accepted_version'] != running['current_version'] + 1):
            raise ValueError('current Unload must have a new key and advance the resumed version')
        report['current']['drain_held'] = self.drain.wait_held(accepted)
        report['current']['revocation_gate_monotonic'] = time.monotonic()
        self.drain._release_relay()
        report['current']['relay_exit_monotonic'] = time.monotonic()
        self.peer.progress('after-current-unload')
        if not equal(control.query(), peer_running):
            raise ValueError('current Unload changed peer lifecycle authority')
        self.target.observe_revoked()
        self._before_expiry('after-target-exit-and-peer-progress')
        self.drain.report['completed'] = True

    def close(self):
        results = {}
        for name, observer in (('drain', self.drain), ('target', self.target), ('peer', self.peer)):
            if observer is None:
                continue
            try:
                results[name] = observer.close()
            except Exception as error:
                results[name] = dict(cleanup_unknown=True, failure_type=type(error).__name__)
        results['cleanup_unknown'] = any(row['cleanup_unknown'] for row in results.values())
        return results

    def cleanup_after_success(self, runtime):
        return self.drain.cleanup_after_success(runtime)
