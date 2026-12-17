"""Hold one stock SDK upload across the original Gate C Unload and Resume."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

from concurrent.futures import ThreadPoolExecutor
import os
import re
import time
from uuid import uuid4

from lifecycle_unload_data_drain import _live_routes
from lifecycle_unload_runtime import open_original_candidate_pidfd, original_process, pidfd_exited
from training_checkpoint_acceptance import require


INFLIGHT_MODE = 'retain-inflight-write'
NEW_CONTENT = b'new-generation-only\n'
PREFIX_BYTES = 256 * 1024
UPLOAD_ERRORS = {'ReadError', 'WriteError', 'RemoteProtocolError',
                 'AuthenticationException', 'SandboxException'}


def hold_upload(stack, client, sandbox, native, running, ports, root):
    from e2b.exceptions import FileNotFoundException
    from transfer_interruption import PausedUpload, UPLOAD_PREFIX

    require(UPLOAD_PREFIX == PREFIX_BYTES, 'stock upload fixture prefix changed')

    class DistinctTail(PausedUpload):
        def read(self, size=-1):
            before = self.sent
            data = super().read(size)
            return b'Y' * len(data) if before >= UPLOAD_PREFIX else data

    path = str(root / ('gate-c-inflight-' + uuid4().hex))
    producer = DistinctTail()
    executor = stack.enter_context(ThreadPoolExecutor(max_workers=1, thread_name_prefix='gate-c-original-sdk'))
    stack.callback(producer.release.set)

    def routes():
        return {key: row for port in ports for key, (_, row) in
                _live_routes(native, running, branch_port=port).items()}

    deadline = time.monotonic() + min(8, client.remaining())
    require(not routes(), 'unexpected live SDK branch route before starting the unique upload')
    transfer = executor.submit(sandbox.files.write, path, producer,
                               request_timeout=min(55, client.remaining()), use_octet_stream=True)
    require(producer.blocked.wait(max(0, deadline-time.monotonic())), 'stock SDK upload did not reach producer barrier')
    while time.monotonic() < deadline:
        require(not transfer.done(), 'original SDK write settled before Unload')
        prior = routes()
        if len(prior) != 1:
            time.sleep(min(.025, client.remaining()))
            continue
        try:
            prefix = sandbox.files.read(path, format='bytes', request_timeout=min(3, client.remaining()))
        except FileNotFoundException:
            prefix = b''
        live = routes()
        if prefix and prior == live:
            require(len(prefix) <= UPLOAD_PREFIX and prefix == b'X' * len(prefix)
                    and not transfer.done(), 'original guest upload prefix or route changed')
            route, = prior.values()
            pidfd = open_original_candidate_pidfd(route['process'])
            stack.callback(os.close, pidfd)
            return dict(path=path, producer=producer, transfer=transfer, route=route,
                        pidfd=pidfd, prefix=len(prefix))
        time.sleep(min(.025, client.remaining()))
    raise TimeoutError('original SDK upload did not show both guest bytes and one original bound route')


def upload_error(client, transfer):
    from transfer_interruption import upload_failure

    try:
        transfer.result(timeout=min(10, client.remaining()))
    except Exception as error:
        if not upload_failure(error):
            raise
        return type(error).__name__
    raise AssertionError('original stock SDK upload reported completion after its relay exited')


def confirm_drained(client, upload):
    source = upload['route']['process']
    pidfd = upload['pidfd']
    producer, transfer = upload['producer'], upload['transfer']
    require(pidfd_exited(pidfd) and not original_process(source, pidfd=pidfd)
            and producer.blocked.is_set() and not producer.release.is_set()
            and producer.sent == PREFIX_BYTES,
            'original relay exit or unsent tail was not confirmed during Unloaded')
    # Finish this exact call before Resume. Production drain has already
    # completed, so releasing the local producer cannot delay that boundary.
    upload['tail_release'] = 'not-released'
    if not transfer.done():
        upload['tail_release'] = 'after-relay-exit-before-resume'
        producer.release.set()
    upload['old_sdk_error'] = upload_error(client, transfer)


def finish_upload(client, upload, fresh, sibling):
    path, producer = upload['path'], upload['producer']

    def timeout():
        return min(10, client.remaining())

    captured = fresh.files.read(path, format='bytes', request_timeout=timeout())
    require(upload['prefix'] <= len(captured) <= PREFIX_BYTES and captured == b'X' * len(captured)
            and not sibling.files.exists(path, request_timeout=timeout()),
            'captured bytes changed or became visible to the sibling')
    fresh.files.write(path, NEW_CONTENT, request_timeout=timeout())
    require(fresh.files.read(path, format='bytes', request_timeout=timeout()) == NEW_CONTENT
            and not sibling.files.exists(path, request_timeout=timeout()),
            'fresh write changed or became visible to the sibling')
    return dict(path=path, route=upload['route'], observed_prefix_bytes=upload['prefix'],
                captured_prefix_bytes=len(captured), old_sdk_error=upload['old_sdk_error'],
                original_relay_exited_while_unloaded=True, old_sdk_terminal_before_resume=True,
                tail_release=upload['tail_release'], sdk_tail_bytes=producer.sent-PREFIX_BYTES,
                fresh_write_unchanged=True, sibling_absent=True)


def verify_upload(result, old, new):
    route = result['route']
    require(new['generation'] > old['generation']
            and route['context']['vm'] == old['vm']
            and route['control'] is False and 31000 <= route['branch_port'] <= 31099
            and route['process']['pid'] > 0 and route['process']['start_time_ticks'] > 0
            and re.search(r'/gate-c-inflight-[a-f0-9]{32}$', result['path'])
            and 0 < result['observed_prefix_bytes'] <= result['captured_prefix_bytes'] <= PREFIX_BYTES
            and result['old_sdk_error'] in UPLOAD_ERRORS
            and result['original_relay_exited_while_unloaded']
                is result['old_sdk_terminal_before_resume']
                is result['fresh_write_unchanged'] is result['sibling_absent'] is True
            and type(result['sdk_tail_bytes']) is int and 0 <= result['sdk_tail_bytes'] <= 7 * PREFIX_BYTES
            and (result['tail_release'] == 'after-relay-exit-before-resume'
                 or (result['tail_release'] == 'not-released' and result['sdk_tail_bytes'] == 0)),
            'in-flight SDK write lacks an original relay or isolated new-generation result')
