"""Private evidence for the one original Gate A Create attempt."""

from hashlib import sha256
import json
import os
from pathlib import Path
import stat
import time

from lifecycle_unload_scenario import unique_keys
from tools.system_acceptance import write_once


MAX_LOG_BYTES = 128 * 1024
ROLE_LOGS = ('center.log', 'host-0.log', 'redis.log')


def log_window(path, *, offset=0):
    """Read a bounded suffix of the exact original inode without copying secrets to stdout."""
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_mode & 0o022:
            raise ValueError('protected regular log required')
        end = info.st_size
        start = min(end, max(offset, end - MAX_LOG_BYTES))
        data = os.pread(fd, end - start, start)
        if len(data) != end - start or not os.path.samestat(info, path.lstat()):
            raise ValueError('original log changed during startup readback')
        return dict(device=info.st_dev, inode=info.st_ino, start=start, end=end,
                    truncated=start > offset, sha256=sha256(data).hexdigest(),
                    text=data.decode('utf-8', errors='replace'))
    finally:
        os.close(fd)


def failure_logs(root, logs, console_policy):
    windows = {}
    for name in ROLE_LOGS:
        try:
            windows[name] = log_window(logs / name)
        except (OSError, ValueError) as error:
            windows[name] = dict(unavailable=type(error).__name__, errno=getattr(error, 'errno', None))
    # The bounded deployment supports only discard. In particular a host fault
    # is neither proof of guest boot nor a substitute for guest serial bytes.
    result = dict(role_logs=windows, guest_console=dict(policy=console_policy,
                  state='discarded-by-runtime' if console_policy == 'discard' else 'unobserved'))
    write_once(root / 'gate-a-create-logs.json', result)
    return dict(guest_console=result['guest_console'], role_logs=list(windows))


class CreateStartupFailure(RuntimeError):
    def __init__(self, reason):
        super().__init__(reason)
        self.reason = reason


def wait_running(client, root, accepted):
    """Keep the old key even when the public session advances to cleanup."""
    client.step('wait-running', 200)
    original, current, query_status = None, None, None
    try:
        while True:
            query_status, encoded = client.call('GET', client.path(), key=client.owner_key)
            if query_status == 200:
                current = json.loads(encoded, object_pairs_hook=unique_keys)
                if type(current) is not dict or current.get('session') != accepted['session']:
                    raise CreateStartupFailure('invalid-session-readback')
                if current.get('operation') != accepted['key']:
                    raise CreateStartupFailure('original-create-superseded')
                original = client.check_view(current, accepted)
                if original['phase'] == 'running':
                    client.remaining()
                    client.operation_completed('running', view=original, acceptance=accepted)
                    return original
                if original['phase'] not in ('creating', 'resuming'):
                    raise CreateStartupFailure('original-create-terminal')
            elif query_status != 503:
                raise CreateStartupFailure('original-session-query-rejected')
            time.sleep(min(.1, client.remaining()))
    except Exception as error:
        reason = getattr(error, 'reason', type(error).__name__)
        write_once(root / 'gate-a-create-failure.json', dict(original_create=accepted,
            reason=reason, query_status=query_status, last_original_view=original,
            last_public_view=current))
        if isinstance(error, CreateStartupFailure):
            raise
        raise CreateStartupFailure(reason) from error
