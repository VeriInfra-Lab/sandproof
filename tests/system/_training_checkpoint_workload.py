"""Drive the capture probe through the unmodified E2B command and file APIs."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import json
from pathlib import Path, PurePosixPath
import re
import shlex
import time
from uuid import uuid4


WORKER = Path(__file__).with_name('_training_checkpoint_worker.py')
TIMEOUT = 15


class CheckpointWorkload:
    def __init__(self, scope, *, name=None):
        base = PurePosixPath(scope)
        if (not base.is_absolute() or base == PurePosixPath('/')
                or '..' in base.parts or not re.fullmatch(r'/[a-zA-Z0-9_./-]+', scope)):
            raise ValueError('a declared absolute guest capture scope is required')
        name = name or uuid4().hex
        if re.fullmatch('[0-9a-f]{32}', name) is None:
            raise ValueError('invalid workload name')
        self.root = base / f'checkpoint-probe-{name}'

    def start(self, sandbox, *, workset_mib=0):
        if type(workset_mib) is not int or not 0 <= workset_mib <= 1536:
            raise ValueError('workset must fit the approved 2 GiB guest')
        root = shlex.quote(str(self.root))
        sandbox.commands.run(f'mkdir -m 700 {root}', timeout=TIMEOUT)
        for name, content in (
            ('worker.py', WORKER.read_text(encoding='utf-8')),
            ('marker', 'twelve'),
            ('cursor', 'abcdefghijklmnopqrstuvwxyz0123456789'),
        ):
            sandbox.files.write(str(self.root / name), content, request_timeout=TIMEOUT)
        worker = shlex.quote(str(self.root / 'worker.py'))
        ready = shlex.quote(str(self.root / 'ready'))
        sandbox.commands.run(
            f'setsid python3 {worker} {root} {workset_mib} </dev/null >/dev/null 2>&1 & '
            f'while ! test -f {ready}; do sleep .02; done',
            timeout=TIMEOUT,
        )

    def advance_to_c(self, sandbox):
        sandbox.files.write(str(self.root / 'marker'), 'twenty', request_timeout=TIMEOUT)
        return self.observe(sandbox, 8)

    def observe(self, sandbox, delta=0, *, record_request=None):
        if type(delta) is not int or not 0 <= delta <= 8:
            raise ValueError('invalid workload advance')
        token = uuid4().hex
        if record_request is not None:
            record_request(token)
        request = shlex.quote(str(self.root / 'request'))
        temporary = shlex.quote(str(self.root / f'request-{token}'))
        reply = shlex.quote(str(self.root / 'reply'))
        content = shlex.quote(json.dumps([token, delta]))
        # Unique request token prevents satisfying this probe from a restored
        # reply on disk. Single caller per target. A timed-out step is unknown.
        result = sandbox.commands.run(
            f'test ! -e {request} && printf %s {content} > {temporary} '
            f'&& mv {temporary} {request} && '
            f'while ! grep -q {token} {reply} 2>/dev/null; do sleep .02; done && cat {reply}',
            timeout=TIMEOUT,
        )
        reply_data = json.loads(result.stdout)
        if reply_data.pop('token') != token:
            raise ValueError('workload response does not match the original request')
        reply_data['file'] = sandbox.files.read(str(self.root / 'marker'), request_timeout=TIMEOUT)
        return reply_data

    def start_old_writer(self, sandbox):
        """Hold a real SDK background writer until explicit permission to write."""
        ready = self.root / 'writer-ready'
        permission = self.root / 'allow-old-writer'
        marker = self.root / 'marker'
        writer = """
import json, os, sys, time
from pathlib import Path
ready, permission, marker = map(Path, sys.argv[1:])
stat = Path('/proc/self/stat').read_text().rsplit(')', 1)[1].split()
temporary = ready.with_suffix('.new')
temporary.write_text(json.dumps(dict(pid=os.getpid(), start_ticks=int(stat[19]))))
temporary.replace(ready)
while not permission.exists():
    time.sleep(.02)
marker.write_text('STALE')
"""
        arguments = ' '.join(shlex.quote(str(path)) for path in (ready, permission, marker))
        handle = sandbox.commands.run(f'exec python3 -c {shlex.quote(writer)} {arguments}',
                                      background=True, timeout=120)
        path = shlex.quote(str(ready))
        result = sandbox.commands.run(f'while ! test -f {path}; do sleep .02; done; cat {path}',
                                      timeout=TIMEOUT)
        return handle, json.loads(result.stdout)

    def release_old_writer(self, sandbox):
        """Call on the selected execution only after the old exact process exited."""
        sandbox.files.write(str(self.root / 'allow-old-writer'), 'write permitted',
                            request_timeout=TIMEOUT)
        return sandbox.files.read(str(self.root / 'marker'), request_timeout=TIMEOUT)
