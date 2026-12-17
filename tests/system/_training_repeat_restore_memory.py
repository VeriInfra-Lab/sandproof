"""Bind repeat Restore admission to the live Create and read-only sealed media."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import time

from _hot_fanout_config import WHOLE_ROOT_SCOPE, descriptor_digest
from lifecycle_unload_runtime import original_process, remaining
from tools.build_repeat_restore_guest import FAULT, NORMAL
from tools.check_kvm_host import trusted_path
from tools.system_acceptance import private_path, unique_keys
from training_checkpoint_acceptance import integer, require

MIB = 1024**2
WORKSPACE = '/etc/sandproof-checkpoint/workspace.json'


def trial_descriptor_digest(binding):
    # Use the existing fixed Go TemplateBinding serialization without changing
    # the published operator's set of admitted revisions.
    return descriptor_digest(binding, additional_defaults=(NORMAL, FAULT))


def original_create(conn, session, node, accepted=None):
    header = conn.execute('SELECT length(state_json),reserve_bytes FROM controller_lifecycle_inbox WHERE id=1').fetchone()
    require(header is not None and 0 < header[0] <= header[1] <= 16 * MIB, 'original host inbox size is invalid')
    raw, check = conn.execute('SELECT state_json,sha256 FROM controller_lifecycle_inbox WHERE id=1').fetchone()
    require(len(raw) == header[0] and hashlib.sha256(raw).digest() == check, 'original host inbox checksum differs')
    inbox = json.loads(raw, object_pairs_hook=unique_keys)
    [row] = [row for row in inbox['sessions'] if row['id'] == session]
    require(row['terminal'] is False and row['local'] is not None
            and inbox['config']['node'] == node, 'original carrier is not live on the registered node')
    [intent] = [entry['intent'] for entry in row['entries']
                if entry['intent']['request']['operation']['kind'] == 'create']
    request = intent['request']
    binding = request['binding']
    require(binding['session'] == session and binding['node'] == node
            and request['operation']['target_incarnation'] == row['incarnation']
            and (accepted is None or (binding['key'] == accepted['key']
                                      and intent['accepted_version'] == accepted['accepted_version'])),
            'original host Create does not name the trial carrier')
    return request['operation']['create']


def capacity_configuration(plan, binding, workspace, rootfs, create, policy, case):
    revision = NORMAL if case == 'success' else FAULT
    digest = list(trial_descriptor_digest(binding))
    shape = binding['resources']
    require((binding['template_id'], binding['revision']) == ('wholecheckpoint', revision)
            and workspace['scope'] == policy['scope'] == WHOLE_ROOT_SCOPE
            and create['template_revision'] == f'wholecheckpoint-{revision}'
            and create['template_digest'] == policy['template'] == digest,
            'protected descriptor is not the exact media of this trial Create')
    require(rootfs['sha256'] == binding['rootfs']['sha256']
            and rootfs['bytes'] == binding['rootfs']['size_bytes'] == shape['disk_bytes']
            and create['resources']['memory_bytes'] == shape['host_memory_bytes']
            and create['resources']['disk_bytes'] == shape['disk_bytes']
            and create['resources']['cpu'] == shape['cpu_count'],
            'sealed rootfs or original Create resources differ from the registered descriptor')
    pool = workspace['restore_resources']
    require(integer(shape['memory_mib'], 1), 'registered guest memory is not a positive MiB amount')
    configured = dict(guest_memory_bytes=shape['memory_mib'] * MIB,
                      candidate_memory_bytes=pool['candidate_memory_bytes'],
                      pool_memory_bytes=pool['pool_memory_bytes'])
    require(all(integer(value, 1) and value == plan[name] for name, value in configured.items()),
            'sealed guest, candidate or pool memory differs from the approved plan')
    return dict(**configured, host_memory_bytes=shape['host_memory_bytes'], rootfs_sha256=rootfs['sha256'],
                descriptor_digest=bytes(digest).hex(), revision=create['template_revision'])


def sealed_workspace(rootfs, artifact, deadline):
    """Re-read the bytes and ext4 workspace file through the same sealed fd."""
    path = private_path(rootfs)
    before = path.lstat()
    require(stat.S_ISREG(before.st_mode) and not before.st_mode & 0o222
            and before.st_nlink == 1 and before.st_size == artifact['size_bytes'] == 10 * 1024**3,
            'exact sealed standard rootfs is required for the trial')
    debugfs = trusted_path(Path('/usr/sbin/debugfs'))
    identity = lambda meta: (meta.st_dev, meta.st_ino, meta.st_size, meta.st_mtime_ns, meta.st_ctime_ns, meta.st_mode)
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), 'rb') as stream:
        fd = stream.fileno()
        def stable():
            require(identity(before) == identity(os.fstat(fd)) == identity(path.lstat()),
                    'sealed rootfs identity changed during memory readback')
        stable()
        digest = hashlib.file_digest(stream, 'sha256').hexdigest()
        require(digest == artifact['sha256'], 'sealed rootfs SHA-256 differs from the original Create descriptor')
        def image(command):
            return subprocess.run([str(debugfs), '-R', f'{command} {WORKSPACE}', f'/proc/self/fd/{fd}'],
                                  check=True, pass_fds=(fd,), capture_output=True,
                                  timeout=min(30, remaining(deadline))).stdout
        info = image('stat')
        [length] = re.findall(rb'^User:\s+0\s+Group:\s+0\s+[^\n]*?\bSize:\s+([0-9]+)', info, re.MULTILINE)
        require(re.search(rb'^Inode:\s+\d+\s+Type:\s+regular\s+Mode:\s+0400\b', info, re.MULTILINE),
                'on-disk workspace config must be a protected root-owned file')
        require(0 < int(length) <= 32768, 'on-disk workspace config exceeds its protected bound')
        raw = image('cat')
        require(len(raw) == int(length), 'on-disk workspace config bytes differ from its inode')
        stable()
    return (json.loads(raw, object_pairs_hook=unique_keys),
            dict(bytes=before.st_size, sha256=digest, device=before.st_dev, inode=before.st_ino,
                 workspace_sha256=hashlib.sha256(raw).hexdigest()))


def host_memory_peak(source):
    """Best-effort lifetime host-VMM cgroup readback for this same process."""
    started = time.monotonic_ns()
    require(original_process(source), 'original VMM unavailable for memory readback')
    members = Path('/proc') / str(source['pid']) / 'cgroup'
    entry = members.read_text().strip()
    require(entry.startswith('0::/') and entry != '0::/', 'original VMM cgroup v2 leaf is absent')
    base = Path('/sys/fs/cgroup')
    group = base / entry.removeprefix('0::/')
    require(group.is_relative_to(base) and group.resolve(strict=True) == group, 'original VMM cgroup is not canonical')
    before = group.stat()
    values = {name: (group / ('memory.' + name)).read_text().strip() for name in ('current', 'peak', 'max')}
    pids = (group / 'cgroup.procs').read_text().split()
    after = group.stat()
    require(all(value.isdecimal() for value in values.values()) and str(source['pid']) in pids
            and int(values['current']) <= int(values['peak'])
            and members.read_text().strip() == entry and os.path.samestat(before, after)
            and original_process(source), 'original VMM or memory counters changed')
    return dict(scope='host-vmm-cgroup-lifetime', source=source, cgroup=str(group),
                cgroup_identity=[before.st_dev, before.st_ino], clock='CLOCK_MONOTONIC',
                started_ns=started, finished_ns=time.monotonic_ns(), status='observed',
                **{f'memory_{name}_bytes': int(value) for name, value in values.items()})
