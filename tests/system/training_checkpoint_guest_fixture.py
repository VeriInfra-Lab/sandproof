"""Guest-only fixture for the first saved B; uses the existing checkpoint backend."""
import argparse
from contextlib import contextmanager
import ctypes
from dataclasses import asdict
import errno
import importlib.metadata
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
from types import SimpleNamespace
from urllib.request import Request, urlopen

from _training_checkpoint_workload import CheckpointWorkload
from training_checkpoint_guest_probe import BUDGET, CAPTURE, RUNTIME, Rejected, need


HERE = Path(__file__).resolve()
WORKLOAD = CheckpointWorkload('/work', name='b' * 32)
MODULES = ('vsock.ko', 'vmw_vsock_virtio_transport_common.ko', 'vmw_vsock_virtio_transport.ko')
SDK_PIN = 'ccaf9fc0ffe6ac39c7ec786af7608ab1de19467b'


def guest_sdk(action, token):
    # Same SDK constructor and loopback envd contract as the fixed pilot.
    from e2b import Sandbox
    from e2b.connection_config import ConnectionConfig
    from packaging.version import Version

    sdk = importlib.metadata.distribution('e2b')
    need(sdk.version == '2.51.0' and json.loads(sdk.read_text('direct_url.json'))
         ['vcs_info']['commit_id'] == SDK_PIN, 'fixed SDK provenance missing')
    url = 'http://127.0.0.1:49984'
    if action == 'boot':
        end = time.monotonic() + 8
        while True:
            try:
                with urlopen(url + '/health', timeout=.5) as response:
                    if response.status == 204:
                        break
            except OSError:
                pass
            if time.monotonic() >= end:
                raise TimeoutError('original envd health unavailable')
            time.sleep(.05)
        request = Request(url + '/init', data=json.dumps(dict(accessToken=token, defaultUser='root',
                          defaultWorkdir='/work', envVars={})).encode(),
                          headers={'Content-Type': 'application/json'}, method='POST')
        with urlopen(request, timeout=4) as response:
            need(response.status == 204, 'original envd initialisation unavailable')
        return {}
    config = ConnectionConfig(api_key='private-fixture', api_url='http://127.0.0.1:1',
                              domain='example.invalid', sandbox_url=url, retries=0,
                              request_timeout=10, extra_sandbox_headers={'X-Access-Token': token})
    sandbox = Sandbox(sandbox_id='b-probe', sandbox_domain='example.invalid',
                      envd_version=Version('0.9.0'), envd_access_token=token, connection_config=config)
    if action == 'start':
        WORKLOAD.start(sandbox)
        return WORKLOAD.observe(sandbox)
    if action == 'advance':
        return WORKLOAD.advance_to_c(sandbox)
    return {'before': WORKLOAD.observe(sandbox), 'after': WORKLOAD.observe(sandbox, 1)}


def module_intake(use_modules):
    if use_modules:
        root = Path('/usr/lib/sandproof-checkpoint')
        for module in MODULES:
            path = root / module
            need(path.is_file(), 'approved vsock module is missing')
            # insmod without a force flag. Classify only explicit kernel/insmod
            # ABI diagnostics; permission, racing loads, and other errors are unknown.
            result = subprocess.run(['/usr/sbin/insmod', str(path)], capture_output=True, timeout=8)
            if result.returncode:
                line = result.stderr.lower()
                if any(reason in line for reason in (b'invalid module format', b'exec format error',
                                                      b'unknown symbol', b'disagrees about version')):
                    raise Rejected('module-abi-mismatch')
                raise OSError('vsock module load could not be confirmed')
    try:
        with socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM) as probe:
            probe.bind((socket.VMADDR_CID_ANY, socket.VMADDR_PORT_ANY))
    except AttributeError:
        raise Rejected('no-vsock') from None
    except OSError as error:
        if error.errno in (errno.EAFNOSUPPORT, errno.EPROTONOSUPPORT, errno.ENODEV):
            raise Rejected('no-vsock') from None
        raise


def volume_sizes(_plan, roots):
    return [64 * 1024**2] * len(roots)


class Fixture:
    def __init__(self, root):
        from tools.hot_fanout import checkpoint_linux as linux
        from tools.hot_fanout.checkpoint import Plan
        from tools.hot_fanout.checkpoint_candidate import CandidateScopes
        from tools.hot_fanout.checkpoint_material import CheckpointMaterials, MaterialMounts

        self.linux, self.Plan = linux, Plan
        self.root = root
        root.mkdir(mode=0o700)
        self.base = root / 'base'
        self.base.mkdir()
        self.source_plan = SimpleNamespace(candidate_id='source')
        self.scopes = CandidateScopes(root / 'scopes', Path('/sys/fs/cgroup'))
        self.workers = Path('/sys/fs/cgroup/b-probe-worker')
        self.store = root / 'material'
        materials = CheckpointMaterials(self.store, max_bytes=BUDGET,
                                        volume_sizes=volume_sizes)
        self.source = None
        self.capture_path = root / 'checkpoint'
        self.backend = linux.LinuxCheckpoint(self.capture_path, capability=lambda: True,
            capture_boundary=self.capture_boundary, materials=materials,
            material_mounts=MaterialMounts(root / 'mounts'), candidate_scope=self.scopes.start,
            candidate_lookup=self.scopes.lookup, candidate_retire=self.scopes.retire)
        self.restore_failed = False
        original = linux._criu

        def observed_criu(init, action, *args, **kwargs):
            try:
                return original(init, action, *args, **kwargs)
            except OSError as error:
                if action == 'restore' and str(error) == 'checkpoint tool exited unsuccessfully':
                    self.restore_failed = True
                raise

        linux._criu = observed_criu  # local disposable fixture; existing backend still owns the operation

    def namespaces(self, process):
        need(process.current(), 'original namespace keeper gone')
        return ['/usr/bin/nsenter', '-t', str(process.pid), '--mount', '--pid', '--net', '--']

    def sdk(self, init, action, token):
        prefix = ['/usr/bin/nsenter', '-t', str(init.pid), '--net', '--']
        need(init.current(), 'original SDK namespace gone')
        result = subprocess.run([*prefix, sys.executable, str(HERE), '--sdk-child'],
                                input=json.dumps([action, token]), capture_output=True,
                                text=True, check=True, timeout=55)
        return json.loads(result.stdout)

    def start_envd(self, init):
        prefix = self.namespaces(init)
        subprocess.run([*prefix, '/usr/sbin/ip', 'link', 'set', 'lo', 'up'],
                       stdin=subprocess.DEVNULL, timeout=5, check=True)
        token = secrets.token_hex(24)
        child = subprocess.Popen([*prefix, '/usr/local/bin/envd', '-isnotfc', '-no-cgroups', '-port', '49984'],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL)
        try:
            self.sdk(init, 'boot', token)
        except BaseException:
            child.terminate()
            child.wait(timeout=5)
            raise
        return child, token

    @contextmanager
    def capture_boundary(self, plan):
        need(plan.wire() == CAPTURE and self.source is not None, 'fixture only owns original B capture')
        yield self.source

    def start(self):
        linux = self.linux
        need(self.source is None, 'fixture already started')
        try:
            linux._run_tool([linux.CRIU, 'check', '--no-default-config'], timeout=8)
        except OSError as error:
            if str(error) == 'checkpoint tool exited unsuccessfully':
                raise Rejected('criu-restore-unavailable') from None
            raise
        try:
            linux.probe_workspace_tools(self.root / 'capability')
        except OSError as error:
            if error.errno in (errno.ENOTTY, errno.EOPNOTSUPP):
                raise Rejected('deltafs-capture-unavailable') from None
            raise
        keeper = self.scopes.start(self.source_plan, SimpleNamespace(lowers=(self.base,)))
        envd, self.source_token = self.start_envd(keeper.init)
        before = self.sdk(keeper.init, 'start', self.source_token)
        # Match the SDK's namespace PID/ticks to the actual kernel object before
        # moving only that worker into the backend's dedicated capture scope.
        matches = []
        for proc in Path('/proc').iterdir():
            if not proc.name.isdecimal():
                continue
            try:
                process = linux.Process.read(int(proc.name))
                if (process.pid_namespace == keeper.init.pid_namespace
                        and process.start_ticks == before['start_ticks']
                        and next(row.split()[-1] for row in (proc / 'status').read_text().splitlines()
                                 if row.startswith('NSpid:')) == str(before['pid'])):
                    matches.append(process)
            except (FileNotFoundError, ProcessLookupError, StopIteration):
                continue
        need(len(matches) == 1, 'SDK original workload identity unavailable')
        [worker] = matches
        self.workers.mkdir()
        (self.workers / 'cgroup.procs').write_text(str(worker.pid))
        need(worker.current(), 'original worker changed while reserving capture scope')
        self.source_envd = envd
        self.source = linux.Source(keeper.init, worker, self.workers, keeper.merged,
                                   (self.base,), keeper.merged.parent / 'upper')
        return {'before': before, 'process': asdict(worker)}

    def retire_source(self):
        source = self.source
        need(source is not None and source.worker.current(), 'original source unavailable')
        after = self.sdk(source.init, 'advance', self.source_token)
        # The original backend explicitly rejects the next capture until its
        # active upper is reconciled. Use the actual attempt and retain the reason.
        try:
            self.backend._capture(self.Plan.parse(dict(CAPTURE, operation_id='capture-next')))
        except ValueError as error:
            need(str(error) == 'checkpoint source upper requires reconciliation',
                 'continuous-capture result unknown')
            continuity = {'status': 'rejected', 'reason': 'deltafs-continuous-capture-unavailable'}
        else:
            raise ValueError('fixture must be updated to validate supported continuous capture')
        (self.workers / 'cgroup.kill').write_text('1')
        self.linux._wait(lambda: not source.worker.current() and not self.linux._pids(self.workers))
        self.workers.rmdir()
        need(self.scopes.retire(self.source_plan), 'source workspace/cgroup cleanup unknown')
        self.source_envd.wait(timeout=5)
        for path in (self.capture_path / CAPTURE['operation_id'], self.store / CAPTURE['operation_id']):
            shutil.rmtree(path)
            need(not path.exists(), 'guest-side original capture material still exists')
        self.source = None
        return dict(after=after, source_gone=True, guest_export_gone=True, continuity=continuity)

    def observe_restored(self, raw_plan, raw_process):
        plan = self.Plan.parse(raw_plan)
        receipt = self.backend.observe(plan)
        need(receipt is not None and receipt['process'] == raw_process,
             'original prepared worker not stopped in its scope')
        candidate = self.scopes.lookup(plan)
        worker = self.linux.Process(**raw_process)
        self.linux._check_workload_files(Path('/proc') / str(worker.pid))
        fd = os.pidfd_open(worker.pid)
        try:
            need(worker.current(), 'prepared worker identity changed')
            signal.pidfd_send_signal(fd, signal.SIGCONT)
        finally:
            os.close(fd)
        # The candidate is exposed only through its own disposable loopback.
        envd, token = self.start_envd(candidate.init)
        try:
            return self.sdk(candidate.init, 'verify', token)
        finally:
            envd.terminate()
            envd.wait(timeout=5)

    def dispatch(self, message):
        action = message['action']
        if action == 'start':
            return self.start()
        if action == 'retire-source':
            return self.retire_source()
        if action == 'restore-status' and self.restore_failed:
            raise Rejected('criu-restore-unavailable')
        if action == 'observe-restored':
            return self.observe_restored(message['plan'], message['process'])
        raise ValueError('unknown fixture action/outcome')


def serve(root, use_modules):
    from tools.hot_fanout import service
    from tools.hot_fanout.checkpoint import CheckpointGuest

    # Early failures before a listener is possible go to bounded serial evidence.
    module_intake(use_modules)
    fixture = Fixture(root)
    with CheckpointGuest(root / 'journal', **RUNTIME, backend=fixture.backend, max_plans=4) as owner:
        threading.Thread(target=service.serve_vsock, args=(None,), kwargs={'checkpoint': owner},
                         daemon=True).start()
        with socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM) as listener:
            listener.bind((socket.VMADDR_CID_ANY, 771))
            listener.listen(1)
            print('SP_CHECKPOINT_B_READY', flush=True)
            while True:
                conn, peer = listener.accept()
                with conn:
                    if peer[0] != socket.VMADDR_CID_HOST:
                        continue
                    conn.settimeout(92)
                    try:
                        reply = dict(status='ok', **fixture.dispatch(service._read_frame(conn)))
                    except Rejected as error:
                        reply = dict(status='rejected', reason=error.reason)
                    except (OSError, ValueError, RuntimeError, KeyError, subprocess.SubprocessError) as error:
                        print('SP_CHECKPOINT_B_ERROR ' + type(error).__name__, flush=True)
                        reply = dict(status='unknown')
                    try:
                        service._write_frame(conn, reply)
                    except OSError:
                        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sdk-child', action='store_true')
    parser.add_argument('--modules', action='store_true', help='load approved fixture modules without force')
    args = parser.parse_args()
    if args.sdk_child:
        action, token = json.loads(sys.stdin.read(1024))
        print(json.dumps(guest_sdk(action, token)))
        return 0
    try:
        serve(Path('/checkpoint-b-probe'), args.modules)
    except Rejected as error:
        print('SP_CHECKPOINT_B_REJECT ' + error.reason, flush=True)
        return 2
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
