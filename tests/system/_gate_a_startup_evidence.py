"""Private evidence for the one original Gate A Create attempt."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

from collections import Counter
from hashlib import sha256
import json
import os
import re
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


def activation_fault_lines(text, binding=None):
    scope = () if binding is None else tuple(
        f'{field}=Some({binding[field]})' for field in ('sandbox', 'generation', 'vm'))
    return [line for line in text.splitlines() if line.startswith('controller_fault ')
            and 'command=Some(ActivateVm)' in line.split()
            and all(field in line.split() for field in scope)]


def activation_projection(lines, *, correlation):
    """Distinguish original Execute from observations without inferring guest state."""
    native, rows = set(), []
    for line in lines:
        fields = dict(part.split('=', 1) for part in line.split()[1:] if '=' in part)
        identity = tuple(fields.get(name, '') for name in ('sandbox', 'operation', 'generation', 'vm'))
        if not all(re.fullmatch(r'Some\([0-9]+\)', value) for value in identity):
            continue
        native.add(tuple(int(value[5:-1]) for value in identity))
        check = fields.get('activation_check')
        if check == 'None':
            check = None
        rows.append(dict(stage=fields.get('stage'), check=check, kind=fields.get('kind'),
                         io_kind=fields.get('io_kind'), guest_http_status=fields.get('guest_http_status')))
    if len(native) != 1 or len(rows) != len(lines):
        return dict(correlation='ambiguous' if lines else 'unobserved', rows=len(lines))
    [identity] = native
    counts = Counter((row['stage'], row['check']) for row in rows)
    return dict(correlation=correlation, rows=len(rows),
        native=dict(zip(('sandbox', 'operation', 'generation', 'vm'), identity)),
        first_execute=next((row for row in rows if row['stage'] == 'Execute'), None),
        last_observe=next((row for row in reversed(rows) if row['stage'] == 'Observe'), None),
        checks=[dict(stage=stage, check=check, rows=count) for (stage, check), count in counts.items()])


def ready_host_log(logs):
    try:
        window = log_window(logs / 'host-0.log')
    except (OSError, ValueError) as error:
        return dict(unavailable=type(error).__name__, errno=getattr(error, 'errno', None))
    return {key: window[key] for key in ('device', 'inode', 'end')}


def failure_logs(root, logs, console_policy, *, ready=None):
    windows = {}
    for name in ROLE_LOGS:
        try:
            windows[name] = log_window(logs / name)
        except (OSError, ValueError) as error:
            windows[name] = dict(unavailable=type(error).__name__, errno=getattr(error, 'errno', None))
    activation = dict(correlation='unbound', rows=0)
    activation_log = None
    if ready is not None and 'end' in ready:
        try:
            window = log_window(logs / 'host-0.log', offset=ready['end'])
            if ((window['device'], window['inode']) == (ready['device'], ready['inode'])
                    and window['end'] >= ready['end']):
                activation_log = window
                activation = activation_projection(activation_fault_lines(window['text']),
                    correlation='original-host-after-readiness')
                activation['window'] = {key: window[key] for key in
                    ('device', 'inode', 'start', 'end', 'sha256', 'truncated')}
        except (OSError, ValueError) as error:
            activation['unavailable'] = type(error).__name__
    # The bounded deployment supports only discard. In particular a host fault
    # is neither proof of guest boot nor a substitute for guest serial bytes.
    result = dict(role_logs=windows, activation=activation, activation_log=activation_log, guest_console=dict(policy=console_policy,
                  state='discarded-by-runtime' if console_policy == 'discard' else 'unobserved'))
    write_once(root / 'gate-a-create-logs.json', result)
    return dict(guest_console=result['guest_console'], role_logs=list(windows), activation=activation)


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
