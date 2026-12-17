"""Bounded PIDFD hold for the private Gate B delete-shared service child."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
from contextlib import ExitStack, contextmanager
import fcntl
import hashlib
import math
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import time

sys.path[:0] = [str(Path(__file__).resolve().parents[i]) for i in (0, 2)]

from lifecycle_unload_runtime import open_original_candidate_pidfd, original_process, pidfd_exited, remaining
from tools.system_acceptance import json_file, private_path, write_once
from training_checkpoint_acceptance import require


def process_state(role):
    return (Path('/proc') / str(role['pid']) / 'stat').read_text().rsplit(')', 1)[1].split()[0]


def identity(role):
    proc = Path('/proc') / str(role['pid'])
    exe = (proc / 'exe').stat()
    status = dict(line.split(':', 1) for line in (proc / 'status').read_text().splitlines() if ':' in line)
    require(original_process(role)
            and [int(value) for value in status['Uid'].split()] == [role['uid']] * 4
            and [int(value) for value in status['Gid'].split()] == [role['gid']] * 4
            and dict(device=exe.st_dev, inode=exe.st_ino) == role['executable'],
            'private host process differs from the original role')
    return {field: hashlib.sha256((proc / field).read_bytes()).hexdigest() for field in ('cmdline', 'cgroup')}


def await_state(role, descriptor, stopped, deadline):
    while original_process(role, pidfd=descriptor):
        if (process_state(role) in ('T', 't')) == stopped:
            return True
        time.sleep(min(.01, remaining(deadline)))
    return False


def read_intent(output):
    require(output.name == 'gate-b-delete-shared', 'exact private delete-shared run required')
    private_path(output, directory=True)
    return json_file(private_path(output / 'host-hold-intent.json'), limit=16384)


def watchdog(output, host, driver, release, ready):
    intent = read_intent(output)
    role = intent['host']
    deadline = intent['deadline_monotonic']
    pending = select.poll()
    pending.register(driver, select.POLLIN)
    pending.register(release, select.POLLIN | select.POLLHUP)
    reason, sent = 'startup-failure', False
    with private_path(output / 'host-hold.lock').open('r+b') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            require(identity(role) == intent['process_identity'] and not pidfd_exited(host)
                    and process_state(role) not in ('T', 't') and not pending.poll(0),
                    'the original live driver and unrestricted private host are required')
            write_once(output / 'host-hold-armed.json', dict(operation=intent['operation'], host=role))
            remaining(deadline)
            require(not pending.poll(0) and not pidfd_exited(host) and process_state(role) not in ('T', 't'),
                    'driver or host changed before the exact hold')
            sent = True
            signal.pidfd_send_signal(host, signal.SIGSTOP)
            require(await_state(role, host, True, deadline), 'private host exited before hold')
            os.write(ready, b'R')
            events = pending.poll(math.ceil(remaining(deadline) * 1000))
            if not events or time.monotonic() >= deadline:
                reason = 'deadline'
            elif any(fd == release for fd, _ in events):
                # An exiting driver may close its pipe before the pidfd is readable.
                # Only an explicit release byte can acknowledge a normal handoff.
                message = os.read(release, 1)
                require(message in (b'R', b''), 'unexpected private hold control message')
                reason = 'released' if message else 'driver-disconnected'
            else:
                require(pidfd_exited(driver), 'unexpected private hold notification')
                reason = 'driver-disconnected'
        finally:
            resumed = False
            if sent and not pidfd_exited(host):
                signal.pidfd_send_signal(host, signal.SIGCONT)
                resumed = await_state(role, host, False, time.monotonic() + 2)
            write_once(output / 'host-hold-terminal.json', dict(
                operation=intent['operation'], host=role, reason=reason,
                stop_attempted=sent, resumed=resumed, host_exited=pidfd_exited(host)))


@contextmanager
def hold_original_host(processes, role, client, store, output, *, operation, reader):
    require(processes.observe()['host-0'] == role, 'private host role changed before the reader hold')
    role = dict(role, boot_id=Path('/proc/sys/kernel/random/boot_id').read_text().strip())
    original_deadlines = client.deadline, store.deadline
    deadline = min(*original_deadlines, time.monotonic() + 5)
    driver_pid = os.getpid()
    driver_role = dict(pid=driver_pid, boot_id=role['boot_id'],
                       start_time_ticks=int((Path('/proc') / str(driver_pid) / 'stat')
                                            .read_text().rsplit(')', 1)[1].split()[19]))
    write_once(output / 'host-hold-intent.json', dict(operation=operation, reader=reader,
        driver=driver_role, host=role, process_identity=identity(role), deadline_monotonic=deadline))
    (output / 'host-hold.lock').touch(mode=0o600, exist_ok=False)
    with ExitStack() as descriptors:
        host = open_original_candidate_pidfd(role)
        descriptors.callback(os.close, host)
        driver = os.pidfd_open(driver_pid)
        descriptors.callback(os.close, driver)
        release_read, release_write = os.pipe()
        descriptors.callback(os.close, release_read)
        release_pipe = descriptors.enter_context(os.fdopen(release_write, 'wb', buffering=0))
        ready_read, ready_write = os.pipe()
        descriptors.callback(os.close, ready_read)
        ready_pipe = descriptors.enter_context(os.fdopen(ready_write, 'wb', buffering=0))
        companion = subprocess.Popen([sys.executable, '-I', '-B', __file__, 'watchdog', str(output),
            *map(str, (host, driver, release_read, ready_write))],
            pass_fds=(host, driver, release_read, ready_write), start_new_session=True)
        ready_pipe.close()
        try:
            poller = select.poll()
            poller.register(ready_read, select.POLLIN)
            require(poller.poll(math.ceil(remaining(deadline) * 1000)) and os.read(ready_read, 1) == b'R',
                    'exact private host hold was not acknowledged')
            client.deadline = store.deadline = deadline
            yield role
            require(process_state(role) == 'T' and original_process(role, pidfd=host),
                    'private host hold changed before release')
        finally:
            release_pipe.write(b'R')
            release_pipe.close()
            client.deadline, store.deadline = original_deadlines
            require(companion.wait(timeout=8) == 0, 'hold watchdog failed, preserve the private trial')
    terminal = json_file(private_path(output / 'host-hold-terminal.json'), limit=16384)
    require(terminal['reason'] == 'released' and terminal['resumed'] is True
            and terminal['operation'] == operation and terminal['host'] == role,
            'private host was not continued by the original watchdog')


def recover(output):
    """Sole operator only, after this trial driver and watchdog have exited."""
    intent = read_intent(output)
    role = intent['host']
    armed = json_file(private_path(output / 'host-hold-armed.json'), limit=16384)
    require(armed == dict(operation=intent['operation'], host=role), 'exact armed hold evidence required')
    require(time.monotonic() >= intent['deadline_monotonic'] and not original_process(intent['driver']),
            'original driver is still live or hold has not reached its recovery deadline')
    with private_path(output / 'host-hold.lock').open('r+b') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        require(identity(role) == intent['process_identity'], 'different host rejected during recovery')
        descriptor = open_original_candidate_pidfd(role)
        try:
            stopped = process_state(role) in ('T', 't')
            if stopped:
                signal.pidfd_send_signal(descriptor, signal.SIGCONT)
            require(await_state(role, descriptor, False, time.monotonic() + 2),
                    'original private host did not resume')
            write_once(output / 'host-hold-operator-recovery.json',
                       dict(operation=intent['operation'], host=role, continue_sent=stopped, resumed=True))
        finally:
            os.close(descriptor)


if __name__ == '__main__':
    method, directory, *fds = sys.argv[1:]
    if method == 'watchdog':
        def interrupted(signum, _frame):
            raise InterruptedError(signum)

        signal.signal(signal.SIGTERM, interrupted)
        signal.signal(signal.SIGINT, interrupted)
        watchdog(Path(directory), *map(int, fds))
    elif method == 'recover' and not fds and os.geteuid() == 0:
        recover(Path(directory))
    else:
        raise ValueError('expected original watchdog or sole root operator recovery')
