"""Guest-only fixture for the first saved B; uses the existing checkpoint backend."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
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
import selectors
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
from training_checkpoint_guest_probe import BUDGET, CAPTURE, RUNTIME, TRIAL_MODES, Rejected, cold_runtime, need


HERE = Path(__file__).resolve()
WORKLOAD = CheckpointWorkload('/work', name='b' * 32)
MODULES = ('vsock.ko', 'vmw_vsock_virtio_transport_common.ko', 'vmw_vsock_virtio_transport.ko')
SDK_PIN = 'ccaf9fc0ffe6ac39c7ec786af7608ab1de19467b'


def guest_sdk(action, token, session):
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
    sandbox = Sandbox(sandbox_id=session, sandbox_domain='example.invalid',
                      envd_version=Version('0.9.0'), envd_access_token=token, connection_config=config)
    if action == 'start':
        WORKLOAD.start(sandbox)
        return WORKLOAD.observe(sandbox)
    if action == 'observe':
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


CHECK_OUTPUT_LIMIT = 2048


def check_environment():
    mounts = {}
    for line in Path('/proc/self/mountinfo').read_text().splitlines():
        mount, sep, filesystem = line.partition(' - ')
        if sep and (path := mount.split()[4]) in ('/dev', '/dev/pts', '/dev/shm'):
            mounts[path] = filesystem.split()[0]
    status = dict(line.split(':', 1) for line in Path('/proc/self/status').read_text().splitlines()
                  if ':' in line)
    loopback = Path('/sys/class/net/lo/flags')
    flags = int(loopback.read_text(), 16) if loopback.exists() else None
    return {
        'mounts': {name: mounts.get(name) for name in ('/dev', '/dev/pts', '/dev/shm')},
        'ptmx': {'dev': Path('/dev/ptmx').exists(), 'devpts': Path('/dev/pts/ptmx').exists()},
        'loopback': {'flags': flags, 'up': bool(flags & 1) if flags is not None else None},
        'credentials': {name: status[name].strip() for name in ('CapEff', 'CapPrm', 'CapBnd', 'NoNewPrivs')},
        'uid': os.geteuid(),
    }


def bounded_check(argv, *, env, timeout):
    """Drain the actual check output, retaining a bounded printable prefix."""
    payload = bytearray()
    dropped = False
    timed_out = False
    end = time.monotonic() + timeout
    with subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, start_new_session=True) as child:
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(child.stdout, selectors.EVENT_READ)
                while True:
                    remaining = end - time.monotonic()
                    if remaining <= 0 or not ready.select(remaining):
                        raise subprocess.TimeoutExpired(argv, timeout)
                    data = os.read(child.stdout.fileno(), 4096)
                    if not data:
                        break
                    keep = CHECK_OUTPUT_LIMIT - len(payload)
                    payload.extend(data[:keep])
                    dropped |= len(data) > keep
            child.wait(timeout=max(0, end - time.monotonic()))
        except subprocess.TimeoutExpired:
            timed_out = True
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.wait(timeout=5)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=5)
    output = ''.join(chr(byte) if 32 <= byte <= 126 or byte in (9, 10) else '?' for byte in payload)
    return {'exit_code': child.returncode, 'timed_out': timed_out,
            'diagnostic': output, 'truncated': dropped}


def probe_with_diagnostic(linux, scratch, record, *, delta=True):
    # Stable and cold use the original CRIU command without the delta ioctl.
    # The delta comparison keeps the full original capability probe.
    check = [linux.CRIU, 'check', '--no-default-config']
    original = linux._run_tool
    seen = False

    def run(argv, *, fds=(), timeout=30):
        nonlocal seen
        if argv != check or fds:
            return original(argv, fds=fds, timeout=timeout)
        need(not seen, 'original capability check attempted twice')
        seen = True
        evidence = check_environment()
        result = bounded_check(argv, env=linux.ENV, timeout=timeout)
        record(dict(result, environment=evidence))
        if result['timed_out']:
            raise TimeoutError('original CRIU check timed out')
        if result['exit_code'] != 0:
            raise Rejected('criu-check-failed')

    linux._run_tool = run
    try:
        if delta:
            linux.probe_workspace_tools(scratch)
        else:
            need(os.uname().machine == 'x86_64' and hasattr(os, 'pidfd_open'),
                 'unsupported checkpoint guest tools')
            run(check, timeout=linux.DEADLINE)
        need(seen, 'original capability probe did not run CRIU check')
    finally:
        linux._run_tool = original


def volume_sizes(_plan, roots):
    return [64 * 1024**2] * len(roots)


def original_worker_state(source):
    if source is None:
        return {'registered': False}
    worker = source.worker
    record = dict(registered=True, expected_pid=worker.pid, expected_start_ticks=worker.start_ticks,
                  expected_pid_namespace=worker.pid_namespace, present=False)
    proc = Path('/proc') / str(worker.pid)
    try:
        fields = (proc / 'stat').read_text().rsplit(')', 1)[1].split()
        record.update(present=True, state=fields[0], start_ticks=int(fields[19]),
                      zombie=fields[0] == 'Z')
        if not record['zombie']:
            record['pid_namespace'] = (proc / 'ns/pid').stat().st_ino
    except (OSError, ValueError, IndexError) as error:
        record['process_observation_error'] = type(error).__name__
    try:
        if record.get('start_ticks') == worker.start_ticks:
            fd = os.pidfd_open(worker.pid)
            try:
                fields = (proc / 'stat').read_text().rsplit(')', 1)[1].split()
                if int(fields[19]) == worker.start_ticks:
                    with selectors.DefaultSelector() as poll:
                        poll.register(fd, selectors.EVENT_READ)
                        record['pidfd'] = 'exited' if poll.select(0) else 'live-at-observation'
                else:
                    record['pidfd'] = 'identity-changed'
            finally:
                os.close(fd)
    except (OSError, ValueError, IndexError) as error:
        record['pidfd_error'] = type(error).__name__
    try:
        group = source.scope.stat()
        with (source.scope / 'cgroup.procs').open() as stream:
            # The protected profile permits one PID. A larger set is never
            # accepted merely because its first entry is the original worker.
            members = stream.read(128).splitlines()
        record['cgroup'] = dict(device=group.st_dev, inode=group.st_ino,
                                original_is_only_member=members == [str(worker.pid)])
    except OSError as error:
        record['cgroup_observation_error'] = type(error).__name__
    return record


class RetireFailure(RuntimeError):
    def __init__(self, step, code, error, completed):
        super().__init__(code)
        self.detail = dict(step=step, code=code, error=type(error).__name__,
                           completed=list(completed))
        if isinstance(error, OSError) and type(error.errno) is int:
            self.detail['errno'] = error.errno
        if isinstance(error, subprocess.CalledProcessError):
            self.detail['exit_code'] = error.returncode


@contextmanager
def retire_step(completed, step, code):
    try:
        yield
    except (OSError, ValueError, RuntimeError, KeyError, subprocess.SubprocessError) as error:
        raise RetireFailure(step, code, error, completed) from error
    completed.append(step)


class Fixture:
    def __init__(self, root, runtime, mode):
        from tools.hot_fanout import checkpoint_linux as linux
        from tools.hot_fanout.checkpoint import Plan
        from tools.hot_fanout.checkpoint_candidate import CandidateScopes
        from tools.hot_fanout.checkpoint_material import CheckpointMaterials, MaterialMounts

        self.linux, self.Plan = linux, Plan
        self.root = root
        self.runtime = runtime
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
        self.mode = mode
        self.source_before = self.zero_step = self.source_after = None
        self.capture_path = root / 'checkpoint'
        self.backend = linux.LinuxCheckpoint(self.capture_path, capability=lambda: True,
            capture_boundary=self.capture_boundary, materials=materials,
            material_mounts=MaterialMounts(root / 'mounts'), candidate_scope=self.scopes.start,
            candidate_lookup=self.scopes.lookup, candidate_retire=self.scopes.retire,
            capture_mode='delta' if mode == 'delta' else 'stable',
            prove_continuity=self.prove_continuity if mode == 'stable' else None)
        self.restore_failed = False
        self.criu_check = None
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

    def sdk(self, init, action, token, *, session='b-probe'):
        prefix = ['/usr/bin/nsenter', '-t', str(init.pid), '--net', '--']
        need(init.current(), 'original SDK namespace gone')
        result = subprocess.run([*prefix, sys.executable, str(HERE), '--sdk-child'],
                                input=json.dumps([action, token, session]), capture_output=True,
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

    def check_capability(self):
        linux = self.linux
        def record_check(value):
            self.criu_check = value
            print('SP_CHECKPOINT_B_CRIU_CHECK ' + json.dumps(value, separators=(',', ':')), flush=True)

        try:
            probe_with_diagnostic(linux, self.root / 'capability', record_check, delta=self.mode == 'delta')
        except OSError as error:
            if self.mode == 'delta' and error.errno in (errno.ENOTTY, errno.EOPNOTSUPP):
                raise Rejected('deltafs-capture-unavailable') from None
            raise

    def start(self):
        linux = self.linux
        need(self.source is None, 'fixture already started')
        self.check_capability()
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
        self.source_before = before
        return {'before': before, 'process': asdict(worker)}

    def prove_continuity(self, plan, source):
        need(plan.wire() == CAPTURE and source is self.source, 'continuation is for the original capture')
        self.zero_step = self.sdk(source.init, 'observe', self.source_token)
        return self.zero_step == self.source_before

    def capture_observation(self):
        path = self.capture_path / CAPTURE['operation_id'] / 'source-observation'
        with path.open('rb') as stream:
            raw = stream.read(8193)
        need(len(raw) <= 8192, 'oversized original capture observation')
        observation = json.loads(raw)
        need(observation['after_resume']['process'] == asdict(self.source.worker),
             'observation refers to a different original worker')
        return observation

    def advance_stable(self):
        source = self.source
        need(self.mode == 'stable' and self.source_after is None and source is not None
             and self.zero_step is not None and self.zero_step == self.source_before
             and self.linux.source_matches(source), 'original stable SDK continuation is unconfirmed')
        after = self.sdk(source.init, 'advance', self.source_token)
        need(after == dict(self.source_before, counter=20, offset=20, file='twenty')
             and self.linux.source_matches(source), 'original SDK advance did not reach C on the same worker')
        self.source_after = after
        return dict(after=after, zero_step=self.zero_step)

    def retire_source(self):
        completed = []
        source = self.source
        try:
            with retire_step(completed, 'source-identity', 'source-worker-no-longer-current'):
                need(source is not None and source.worker.current(), 'original source unavailable')
        except RetireFailure as error:
            error.detail['worker'] = original_worker_state(source)
            raise
        with retire_step(completed, 'source-namespace', 'source-keeper-no-longer-current'):
            need(source.init.current(), 'original SDK namespace gone')
        with retire_step(completed, 'sdk-advance', 'source-sdk-advance-failed'):
            if self.mode == 'stable':
                need(self.source_after is not None, 'stable SDK advance has no prior readback')
                after = self.source_after
            else:
                after = self.sdk(source.init, 'advance', self.source_token)
        if self.mode == 'stable':
            with retire_step(completed, 'sdk-zero-step', 'original-sdk-continuation-missing'):
                need(self.zero_step is not None and self.zero_step == self.source_before,
                     'stable capture did not prove original SDK continuation')
            continuity = dict(status='sdk-zero-step', before=self.zero_step)
        else:
            continuity = self.delta_reconciliation(completed)
        with retire_step(completed, 'worker-scope-exit', 'worker-exit-or-cgroup-unknown'):
            (self.workers / 'cgroup.kill').write_text('1')
            self.linux._wait(lambda: not source.worker.current() and not self.linux._pids(self.workers))
            self.workers.rmdir()
        with retire_step(completed, 'source-scope-exit', 'source-workspace-or-cgroup-unknown'):
            need(self.scopes.retire(self.source_plan), 'source workspace/cgroup cleanup unknown')
        with retire_step(completed, 'envd-exit', 'source-envd-exit-unconfirmed'):
            self.source_envd.wait(timeout=5)
        for step, path in (
            ('capture-remove', self.capture_path / CAPTURE['operation_id']),
            ('export-remove', self.store / CAPTURE['operation_id']),
        ):
            with retire_step(completed, step, 'source-material-removal-unconfirmed'):
                shutil.rmtree(path)
                need(not path.exists(), 'guest-side original capture material still exists')
        self.source = None
        return dict(after=after, source_gone=True, guest_export_gone=True,
                    continuity=continuity, retire_steps=completed)

    def delta_reconciliation(self, completed):
        # The original backend rejects a second delta capture before upper reconciliation.
        try:
            self.backend._capture(self.Plan.parse(dict(CAPTURE, operation_id='capture-next')))
        except ValueError as error:
            if str(error) != 'checkpoint source upper requires reconciliation':
                raise RetireFailure('second-capture', 'unexpected-capture-refusal', error, completed) from error
            continuity = {'status': 'rejected', 'reason': 'deltafs-continuous-capture-unavailable'}
        except (OSError, RuntimeError, KeyError, subprocess.SubprocessError) as error:
            raise RetireFailure('second-capture', 'second-capture-outcome-unknown', error, completed) from error
        else:
            error = ValueError('fixture must be updated to validate supported continuous capture')
            raise RetireFailure('second-capture', 'unexpected-capture-success', error, completed)
        completed.append('second-capture')
        return continuity

    def observe_restored(self, raw_plan, raw_process):
        plan = self.Plan.parse(raw_plan)
        need((plan.runtime_id, plan.generation)
             == (self.runtime['runtime_id'], self.runtime['generation']), 'wrong prepared runtime')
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
            return self.sdk(candidate.init, 'verify', token, session=plan.target.session_id)
        finally:
            envd.terminate()
            envd.wait(timeout=5)

    def dispatch(self, message):
        action = message['action']
        if action == 'start':
            need(self.mode != 'cold-only-v2' and message['mode'] == self.mode and self.runtime == RUNTIME,
                 'different capture mode cannot start this save source')
            return self.start()
        if action == 'cold-ready':
            need(self.mode == 'cold-only-v2' and self.runtime != RUNTIME and message['runtime'] == self.runtime,
                 'wrong cold-only runtime')
            if self.criu_check is None:
                self.check_capability()
            return {'runtime': self.runtime}
        if action == 'capture-observation':
            return {'observation': self.capture_observation()}
        if action == 'advance-stable':
            return self.advance_stable()
        if action == 'retire-source':
            return self.retire_source()
        if action == 'restore-status' and self.restore_failed:
            raise Rejected('criu-restore-unavailable')
        if action == 'observe-restored':
            return self.observe_restored(message['plan'], message['process'])
        raise ValueError('unknown fixture action/outcome')


class MeteredImport:
    """Fixture-only observation of the bytes actually returned by the socket."""
    def __init__(self, conn):
        self.conn = conn
        self.received = self.sent = 0
        self.header = bytearray()
        self.eof = False

    def settimeout(self, value):
        self.conn.settimeout(value)

    def recv(self, size):
        raw = self.conn.recv(size)
        self.header.extend(raw[:max(4 - len(self.header), 0)])
        self.received += len(raw)
        self.eof |= not raw
        return raw

    def sendall(self, raw):
        self.conn.sendall(raw)
        self.sent += len(raw)

    def evidence(self):
        value = dict(received_after_control_bytes=self.received, ack_bytes=self.sent, eof=self.eof)
        if len(self.header) == 4:
            count = int.from_bytes(self.header, 'big')
            value.update(declared_manifest_bytes=count, material_bytes=max(0, self.received - count - 4))
        return value


def observe_import_wire(service):
    original = service._material_exchange

    def exchange(owner, conn, message):
        if message.get('operation') != 'checkpoint_material_import':
            return original(owner, conn, message)
        observed = MeteredImport(conn)
        try:
            result = original(owner, observed, message)
        except (OSError, ValueError, RuntimeError) as error:
            allowed = {'parse', '_read_exact', '_host_records', '_size', '_stage', '_check_budget', '_hash_stream',
                       'import_materials', 'import_adopted', '_seal', '_write_frame', 'recv', 'sendall'}
            locations = []
            tb = error.__traceback__
            while tb is not None:
                name = tb.tb_frame.f_code.co_name
                if name in allowed:
                    locations.append(name)
                tb = tb.tb_next
            value = dict(observed.evidence(), version=message.get('version'), status='failed',
                         error=type(error).__name__, errno=getattr(error, 'errno', None),
                         checks=locations[-12:])
            print('SP_CHECKPOINT_B_IMPORT ' + json.dumps(value, separators=(',', ':')), flush=True)
            raise
        print('SP_CHECKPOINT_B_IMPORT ' + json.dumps(dict(observed.evidence(), version=message['version'], status='imported'),
                                                     separators=(',', ':')), flush=True)
        return result

    service._material_exchange = exchange


def serve(root, use_modules, runtime, mode):
    from tools.hot_fanout import service
    from tools.hot_fanout.checkpoint import CheckpointGuest

    # Early failures before a listener is possible go to bounded serial evidence.
    module_intake(use_modules)
    observe_import_wire(service)
    fixture = Fixture(root, runtime, mode)
    with CheckpointGuest(root / 'journal', **runtime, backend=fixture.backend, max_plans=4) as owner:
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
                    except RetireFailure as error:
                        print('SP_CHECKPOINT_B_RETIRE ' + json.dumps(error.detail, separators=(',', ':')),
                              flush=True)
                        reply = dict(status='unknown', retire_failure=error.detail)
                    except (OSError, ValueError, RuntimeError, KeyError, subprocess.SubprocessError) as error:
                        print('SP_CHECKPOINT_B_ERROR ' + type(error).__name__, flush=True)
                        reply = dict(status='unknown')
                    if fixture.criu_check is not None:
                        reply['criu_check'] = fixture.criu_check
                    try:
                        service._write_frame(conn, reply)
                    except OSError:
                        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sdk-child', action='store_true')
    parser.add_argument('--modules', action='store_true', help='load approved fixture modules without force')
    parser.add_argument('--cold-id')
    parser.add_argument('--mode', choices=TRIAL_MODES)
    args = parser.parse_args()
    if args.sdk_child:
        action, token, session = json.loads(sys.stdin.read(1024))
        print(json.dumps(guest_sdk(action, token, session)))
        return 0
    if args.mode is None or (args.mode == 'cold-only-v2') != (args.cold_id is not None):
        parser.error('exact guest mode and cold identity are required')
    try:
        runtime = cold_runtime(args.cold_id) if args.cold_id is not None else RUNTIME
        serve(Path('/checkpoint-b-probe'), args.modules, runtime, args.mode)
    except Rejected as error:
        print('SP_CHECKPOINT_B_REJECT ' + error.reason, flush=True)
        return 2
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
