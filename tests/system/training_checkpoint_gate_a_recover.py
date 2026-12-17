"""Archive and, only with --settle, retire a failed isolated Gate A Create."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
from contextlib import ExitStack, closing, contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import select
import signal
import shutil
import sqlite3
import stat
import subprocess
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _center_host_services import command, process_facts, role_facts
from _gate_a_startup_evidence import ROLE_LOGS, activation_fault_lines, activation_projection, log_window
from lifecycle_unload_runtime import checked_source_records, material_source_charge, original_process
from sdk_c02_acceptance import processes_in_uid_range
from tools import service_cgroup
from tools.ci_e2e_supervisor import HostLease
from tools.single_host_storage import image_identity
from tools.system_acceptance import json_file, private_path, write_once


RUNS = Path('/data2/sandproof/runs')
MANUAL_LOCK = Path('/data2/sandproof/manual.lock')
SUPERVISOR = Path('/var/lib/sandproof-ci/supervisor')
BOOT_ID = Path('/proc/sys/kernel/random/boot_id')
ZERO = dict(instances=0, cpu=0, memory_bytes=0, disk_bytes=0)
MATERIAL_TABLES = ('host_checkpoint_capture', 'host_checkpoint_material',
                   'host_checkpoint_material_parent', 'host_checkpoint_material_reader',
                   'host_checkpoint_material_retirement', 'host_checkpoint_preparation',
                   'controller_capacity_reservations')


def require(condition, message):
    if not condition:
        raise ValueError(message)


def regular(path, *, uid=0):
    info = path.lstat()
    require(path.resolve(strict=True) == path and stat.S_ISREG(info.st_mode)
            and info.st_uid == uid and info.st_nlink == 1 and not info.st_mode & 0o022,
            f'changed protected file {path.name}')
    return path


def record(path, *, uid=0, limit=4 * 1024**2):
    return json_file(regular(path, uid=uid), limit=limit)


def stamp(path):
    info = path.stat()
    return f'{info.st_dev}:{info.st_ino}'


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def run(*args):
    return subprocess.check_output(args, timeout=45, text=True)


def original_pid(proc_stat):
    return int(proc_stat.rsplit(') ', 1)[1].split()[19])


def cgroup_empty(path):
    return 'populated 0' in (path / 'cgroup.events').read_text().splitlines()


def no_uid_processes(uids, allowed=()):
    for uid in uids:
        # The established helper checks all real/effective/saved/fs UID fields.
        procs = processes_in_uid_range(uid, uid)
        require(not (set(int(pid) for pid in procs) - set(allowed)),
                'unexpected original UID process')


def check_lease(lease):
    for name in ('paused', 'exclusive-host'):
        require(record(SUPERVISOR / name) == {'e2e': lease}, 'original lease marker changed')


def take_lock(path, stack, *, inherited=None):
    if inherited is not None:
        info = os.fstat(inherited)
        require(os.path.samestat(info, path.stat()), 'inherited lock belongs to another file')
        fd = inherited
    else:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
        stack.callback(os.close, fd)
    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    return fd


class LivePid:
    def __init__(self, pid, fd):
        self.pid, self.fd = pid, fd

    def poll(self):
        poller = select.poll()
        poller.register(self.fd, select.POLLIN)
        return 0 if poller.poll(0) else None

    def stop(self):
        require(self.poll() is None, 'original manager exited before requested stop')
        signal.pidfd_send_signal(self.fd, signal.SIGTERM)
        poller = select.poll()
        poller.register(self.fd, select.POLLIN)
        require(poller.poll(15000), 'original manager did not exit after SIGTERM')


def original_roles(data, root, cgroup, candidate, configuration_sha256, stack, prior=None):
    [center] = data.glob('sp*/center/control/center.json')
    redis = center.parents[2] / 'redis' / 'redis.conf'
    host = root / 'control/host.json'
    expected = {'center': (center.with_name('sandproof-center'), center, 65532),
                'host-0': (host.with_name('sandproof-host'), host, 0),
                'redis': (redis.with_name('redis-server'), redis, 65533)}
    configurations = {name: role_facts(path.parent, path, uid=uid, gid=uid)
                      for name, (_, path, uid) in expected.items()}
    fingerprint = hashlib.sha256(json.dumps(configurations, sort_keys=True, separators=(',', ':')).encode())
    require(fingerprint.hexdigest() == configuration_sha256, 'original role configuration identity changed')
    live, facts = {}, {}
    for pid in service_cgroup.observe(cgroup)['pids']:
        proc = Path('/proc') / str(pid)
        matches = [name for name, (binary, _, _) in expected.items()
                   if os.path.samestat((proc / 'exe').stat(), binary.stat())]
        require(len(matches) == 1 and matches[0] not in live, 'foreign process in original cgroup')
        name = matches[0]
        binary, config, uid = expected[name]
        regular(config, uid=uid)
        if name != 'redis':
            require(digest(binary) == candidate['artifacts'][name.split('-')[0]]['sha256'],
                    'live original product role has a different digest')
        fd = os.pidfd_open(pid)
        stack.callback(os.close, fd)
        live[name] = LivePid(pid, fd)
        argv = [binary, config] if name == 'redis' else None
        facts[name] = process_facts(live[name], binary, config, cgroup, uid=uid, gid=uid, argv=argv)
        for number in (1, 2):
            require(os.path.samestat((proc / 'fd' / str(number)).stat(),
                                     (root / 'control-logs' / (name + '.log')).stat()),
                    'manager does not own original stdout/stderr log')
    require((prior is None and set(live) == set(expected)) or
            (prior is not None and all(value == prior[name] for name, value in facts.items())),
            'original manager cohort changed')
    previous = root / 'gate-a-ready-processes.json'
    if previous.exists():
        require(record(previous) == (prior if prior is not None else facts),
                'live cohort differs from pre-Create receipt')
    return expected, live, facts


def validate_cleaned(current, accepted):
    require(current['session'] == accepted['session'] and current['phase'] == 'cleaned'
            and current['current_version'] > accepted['accepted_version']
            and current['operation'] != accepted['key']
            and all(current['operation'][key] == accepted['key'][key] for key in ('owner', 'deployment')),
            'original owner did not observe an authoritative replacement Cleaned')
    return current


def owner_lookup(config, accepted):
    owner_id = accepted['key']['owner']
    require(type(owner_id) is str and re.fullmatch(r'[1-9][0-9]{0,19}', owner_id) is not None,
            'noncanonical original owner')
    owners = [row['secret'] for row in config['credentials']
              if type(row['tenant']) is int and str(row['tenant']) == owner_id]
    require(len(owners) == 1, 'unknown or duplicate original owner credential')
    require(re.fullmatch(r'127\.0\.0\.1:[0-9]{1,5}', config['bind'])
            and re.fullmatch(r'[A-Za-z0-9_.-]{1,128}', accepted['session'])
            and config['deployment_id'] == accepted['key']['deployment'], 'foreign original owner API')
    req = urllib.request.Request('http://' + config['bind'] + '/sandproof/lifecycle/sessions/'
                                + accepted['session'], headers={'X-API-Key': owners[0]})
    try:
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=5) as response:
            raw = response.read(65537)
    except urllib.error.HTTPError as error:
        error.close()
        if error.code != 404:
            raise
        return dict(http_status=404, observed_at_unix_ns=time.time_ns(), view=None)
    require(len(raw) <= 65536, 'public query response exceeds bound')
    return dict(http_status=200, observed_at_unix_ns=time.time_ns(),
                view=validate_cleaned(json.loads(raw), accepted))


def prior_cleaned_evidence(path, pin, job, accepted):
    require(path.parent == job / 'coordinator-query' and re.fullmatch(r'[0-9]{19}\.json', path.name)
            and re.fullmatch(r'[0-9a-f]{64}', pin), 'protected independent original owner readback required')
    private_path(path.parent, directory=True)
    before = regular(path).stat()
    require(0 < before.st_size <= 65536, 'independent owner readback exceeds bound')
    raw = path.read_bytes()
    after = path.stat()
    require(hashlib.sha256(raw).hexdigest() == pin and os.path.samestat(before, after)
            and (after.st_size, after.st_mtime_ns, after.st_ctime_ns)
                == (before.st_size, before.st_mtime_ns, before.st_ctime_ns),
            'independent original Cleaned bytes changed')
    observed_at = int(path.stem)
    require(abs(before.st_mtime_ns - observed_at) <= 2 * 10**9 and observed_at <= time.time_ns(),
            'independent owner readback clock does not match original file')
    return dict(http_status=200, observed_at_unix_ns=observed_at,
                view=validate_cleaned(json.loads(raw), accepted), independent_path=str(path),
                sha256=pin, original_utf8=raw.decode('utf-8'))


def public_evidence(config, accepted, previous):
    latest = owner_lookup(config, accepted)
    if latest['http_status'] == 200:
        require(previous is None or previous['view'] == latest['view'],
                'original public Cleaned identity changed')
        return dict(cleaned=previous or latest, latest=latest)
    require(previous is not None, 'current original owner 404 has no protected prior 200 Cleaned')
    retention_ms = config['bounds']['result_retention_ms']
    require(type(retention_ms) is int and retention_ms > 0, 'original result retention policy required')
    elapsed_ns = latest['observed_at_unix_ns'] - previous['observed_at_unix_ns']
    require(elapsed_ns >= retention_ms * 10**6, 'original owner 404 predates conservative retention bound')
    return dict(cleaned=previous, latest=latest, policy_retention_ms=retention_ms,
                first_absence_observed_unix_ns=latest['observed_at_unix_ns'],
                last_presence_observed_unix_ns=previous['observed_at_unix_ns'])


def node_capacity(readiness, expected_node):
    """Recognize the original one-slot trial's delayed instance release."""
    require(readiness['schema_version'] == 1, 'unknown original center readiness schema')
    node = readiness['node']
    require(node['identity'] == expected_node and node['mode'] == 'accepting',
            'original registered node is foreign or not accepting')
    free, limit = node['free'], node['limit']
    require(set(free) == set(limit) == set(ZERO)
            and all(type(n) is int and n >= 0 for n in (*free.values(), *limit.values()))
            and limit['instances'] == 1 and free['instances'] in (0, 1)
            and all(free[field] == limit[field] for field in ZERO if field != 'instances'),
            'original node capacity differs beyond the one pending instance')
    return free['instances'] == limit['instances']


def read_capacity(roles, group, host):
    binary, path, _ = roles['host-0']
    readiness = command(binary, path, group, action='observe-center', timeout=15)
    return readiness, node_capacity(readiness, host['inbox']['node'])


def retain_first_absence(earlier, latest):
    if 'first_absence_observed_unix_ns' in earlier and 'first_absence_observed_unix_ns' in latest:
        latest = latest | {'first_absence_observed_unix_ns': min(
            earlier['first_absence_observed_unix_ns'], latest['first_absence_observed_unix_ns'])}
    return latest


def center_original_result(audit, config, host, accepted, public):
    require(audit['deployment'] == config['deployment_id'] and audit['reserved_resources'] == ZERO,
            'original center charge remains or is foreign')
    require(len(audit['sandboxes']) <= 1, 'unexpected second trial session in original Redis authority')
    if audit['sandboxes']:
        [row] = audit['sandboxes']
        require(row['create']['binding']['session'] == accepted['session'], 'foreign original session in audit')
        [create] = [value for value in row['operations'] if value['binding']['key'] == accepted['key']]
        require(row['released'] is True and row['phase'] == 'cleaned'
                and create['accepted_version'] == accepted['accepted_version'] and create['operation']['kind'] == 'create',
                'original Redis lookup lost the original keyed Create')
        return dict(state='retained-keyed-create', create=create)
    require(public['latest']['http_status'] == 404 and 'policy_retention_ms' in public,
            'original Redis session absent without independently observed expiry')
    clean = public['cleaned']['view']
    matching = []
    for lane in audit['retention_lanes']:
        terminal = lane['last_retired']
        if lane['node'] != host['inbox']['node'] or terminal is None:
            continue
        intent = terminal['request']
        binding = intent['request']['binding']
        retained = intent['retention']
        if (terminal['status'] == 'cleaned' and binding['session'] == accepted['session']
                and binding['key'] == clean['operation'] and binding['node'] == host['inbox']['node']
                and intent['accepted_version'] == clean['current_version']
                and intent['request']['operation']['kind'] == 'destroy'
                and lane['retention_slot'] == retained['slot'] and lane['retired_through'] == retained['window']):
            matching.append(lane)
    require(len(matching) == 1, 'original Redis audit lacks exact terminal retirement witness')
    return dict(state='retired-original-window', lane=matching[0],
                configured_retention_ms=public['policy_retention_ms'],
                last_presence_observed_unix_ns=public['last_presence_observed_unix_ns'],
                first_absence_observed_unix_ns=public['first_absence_observed_unix_ns'])


def host_live_readback(config, root, accepted):
    """Use protected state and SQLite without taking the live host writer lease."""
    native = config['native']
    database = regular(Path(native['database']))
    state = Path(native['node_state_dir'])
    require(database == root / 'db/controller.db' and state == root / 'state',
            'different original host SQL or physical root')
    slot_path = private_path(state / 'host-slots', directory=True)
    [slot_file] = list(slot_path.iterdir())
    require(slot_file.name == '0.json', 'one original staged slot required')
    slot = record(slot_file)['value']
    binding = slot['context']['binding']
    require(str(binding['owner']) == accepted['key']['owner'] and slot['phase'] == 'Free',
            'original physical slot is not Free')
    retirement = slot['retirement']
    source = retirement['manifest']['process']
    require(source is not None and not original_process(source),
            'original VMM PID/start clock remains present or was never recorded')
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True, timeout=3)) as conn:
        conn.execute('PRAGMA query_only = ON')
        conn.execute('BEGIN')
        [sql_context] = [json.loads(raw) for (raw,) in conn.execute(
            'SELECT context_json FROM controller_host_slots')]
        require(sql_context == slot['context'], 'physical Free slot and native SQL binding differ')
        records = checked_source_records(conn, config, time.monotonic() + 20)
        require(all(material_source_charge(row) == 0 and
                    (row['restore'] is None or row['restore']['material_use'] is False) for row in records),
                'unsettled native material usage or pins')
        empty = {name: conn.execute(f'SELECT count(*) FROM {name}').fetchone()[0] for name in MATERIAL_TABLES}
    require(not any(empty.values()), 'unexpected host material or capacity rows')
    for path in (Path(config['capture']['layout_parent']) / 's', root / 'checkpoint-materials',
                 Path(native['chroot_base']) / '.claims'):
        require(path.is_relative_to(root) and path.resolve(strict=True) == path and path.is_dir()
                and path.stat().st_uid == 0 and not path.stat().st_mode & 0o022 and not any(path.iterdir()),
                f'nonempty or unprotected original physical scope {path.name}')
    require(record(slot_file)['value'] == slot and not original_process(source),
            'protected host slot or original VMM identity changed during readback')
    return dict(context=slot['context'], phase='Free', original_vmm=source,
                original_vmm_present=False, empty_tables=empty, source_records=len(records))


def host_offline_audit(config, roles, group, observed, accepted):
    binary, path, _ = roles['host-0']
    audit = command(binary, path, group)
    require(audit['node'] == config['inbox']['node']
            and audit['host_slots'] == [[observed['context'], 'Free']],
            'original host offline inventory disagrees with physical Free')
    rows = [row for row in audit['operations'] if row['binding']['session'] == accepted['session']
            and row['binding']['key'] == accepted['key']]
    require(len(rows) <= 1, 'duplicate original Create in host inbox')
    # Product GC may already have retired the keyed host inbox entry.
    return dict(audit=audit, original_create=rows[0] if rows else None)


def archive_logs(output, root, roles, host, accepted, policy):
    logs = {name: log_window(root / 'control-logs' / name) for name in ROLE_LOGS}
    redis = roles['redis'][1].with_name('redis.log')
    if redis.exists():
        logs['redis-configured.log'] = log_window(redis)
    binding = host['context']['binding']
    faults = activation_fault_lines(logs['host-0.log']['text'], binding)
    activation = activation_projection(faults, correlation='original-retired-slot')
    operations = sorted({m.group(1) for line in faults if (m := re.search(r'\boperation=Some\((\d+)\)', line))})
    require(len(operations) <= 1, 'ambiguous original native ActivateVm operation')
    write_once(output / 'startup-logs.json', dict(original_create=accepted, native_slot_binding=binding,
        native_activate_operation=operations[0] if operations else None, activate_faults=faults,
        activation=activation, captured_logs=logs, guest_console=dict(policy=policy,
            state='discarded-by-runtime' if policy == 'discard' else 'unobserved')))
    return activation


def archive_aof(redis_config, output):
    # Use the fixed Redis launcher layout and archive only the original AOF set.
    root = redis_config.parent / 'appendonlydir'
    require(root.resolve(strict=True) == root and root.is_dir() and root.stat().st_uid == 65533
            and not root.stat().st_mode & 0o022, 'foreign original Redis AOF directory')
    entries = sorted(root.iterdir())
    require(1 <= len(entries) <= 16 and sum(path.lstat().st_size for path in entries) <= 512 * 1024**2,
            'original AOF exceeds archive budget')
    for path in entries:
        require(re.fullmatch(r'appendonly\.aof(?:\.[0-9]+\.(?:base\.rdb|incr\.aof)|\.manifest)', path.name),
                'unrecognised original AOF file')
        regular(path, uid=65533)
        target = output / ('redis-' + path.name)
        if target.exists():
            require(digest(regular(target)) == digest(path), 'archived original Redis AOF differs')
            continue
        with path.open('rb') as source, target.open('xb') as destination:
            os.fchmod(destination.fileno(), 0o600)
            shutil.copyfileobj(source, destination)
            destination.flush()
            os.fsync(destination.fileno())


def archive_database(database, output):
    require(database.stat().st_size <= 1024**3, 'original DB exceeds archive budget')
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True, timeout=3)) as source:
        source.execute('PRAGMA query_only = ON')
        with closing(sqlite3.connect(output)) as destination:
            source.backup(destination)
    output.chmod(0o600)
    with output.open('rb') as stream:
        os.fsync(stream.fileno())


def seal(output, name):
    members = sorted(output.iterdir())
    write_once(output / name, {p.name: {'sha256': digest(regular(p)), 'bytes': p.stat().st_size}
                               for p in members})


def check_seal(output, name):
    manifest = record(output / name)
    for basename, expected in manifest.items():
        require(Path(basename).name == basename, 'foreign archived name')
        path = regular(output / basename)
        require(digest(path) == expected['sha256'] and path.stat().st_size == expected['bytes'],
                'original archive seal changed')


def receipt(output, name, value):
    path = output / (name + '.json')
    if path.exists():
        require(record(path, limit=16 * 1024**2) == value, f'changed original {name} receipt')
    else:
        write_once(path, value)


def stop_role(name, output, live, facts, boot_id):
    source = facts[name] | {'boot_id': boot_id}
    intent = output / (name + '-stop-intent.json')
    if name in live:
        receipt(output, name + '-stop-intent', source)
        live[name].stop()
    else:
        require(intent.exists() and record(intent) == source,
                'original role vanished without its recorded stop intent')
    bound_pidfd = live[name].fd if name in live else None
    deadline = time.monotonic() + 2
    while original_process(source, pidfd=bound_pidfd) and time.monotonic() < deadline:
        time.sleep(.05)
    require(not original_process(source, pidfd=bound_pidfd), 'original role PID/start clock still present')
    receipt(output, name + '-exit', source)


def verify_donor(alias, projection):
    donor = private_path(alias / 'donor', directory=True)
    expected = {donor / name for name in ('kernel', 'rootfs.ext4', 'receipt.json', 'tools-manifest.json')}
    require(set(donor.iterdir()) == expected, 'projected donor file set changed')
    for name, value in projection['files'].items():
        path = regular(Path(value['projected']))
        info = path.stat()
        require(path in {donor / 'kernel', donor / 'rootfs.ext4'} and
                [info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns]
                == value['projected_identity'], f'projected donor {name} changed')
    for name, key in (('receipt.json', 'projected_receipt_sha256'), ('tools-manifest.json', 'tools_manifest_sha256')):
        require(digest(regular(donor / name)) == projection[key], 'projected donor receipt changed')
    return donor, expected


def recover(args, keeper, stack):
    job, alias = args.job, Path(keeper['alias'])
    require(os.readlink('/proc/self/ns/mnt') == keeper['mount_namespace'], 'original mount namespace required')
    inputs = alias / 'inputs'
    alias_name, alias_inode, alias_base = regular(inputs / 'alias-identity.txt').read_text().splitlines()
    require(alias_name == str(alias) and stamp(alias) == alias_inode == stamp(job / 'trial'),
            'original bind identity changed')
    storage = alias / 'storage'
    control, data = storage / 'control', storage / 'data'
    root, quotas = data / 'r', data / 'q'
    quota = record(quotas / 'quota-receipt.json')
    deployment = control / 'lifecycle-deployment.json'
    approved = record(inputs / 'independent-review.json')
    candidate = record(inputs / 'candidate.json')
    projection = record(inputs / 'donor-projection.json')
    lease = args.lease
    require(candidate['candidate'] == approved['candidate'] == projection['candidate'] == args.candidate
            and lease == approved['lease'] == projection['lease'] == quota['host_lease_identity']
            and approved['deployment_sha256'] == quota['deployment_receipt_sha256'] == digest(regular(deployment))
            and approved['independent_readback_sha256'] == digest(regular(inputs / 'deployment-independent.json'))
            and approved['donor_projection_sha256'] == digest(regular(inputs / 'donor-projection.json'))
            and quota['ci_state_root'] == str(SUPERVISOR) and quota['mount'] == str(data)
            and all(quota[key] is True for key in ('accounting', 'enforcement', 'actual_readback_verified')),
            'original candidate, approval, lease, or volume does not match')
    check_lease(lease)
    native = regular(job / 'trial/storage/control/native.lock')
    lock = native.stat() if args.check_capacity else os.fstat(take_lock(native, stack))
    require(stamp(control / 'native.lock') == stamp(native) and
            quota['native_lock_identity'] == record(deployment)['native_lock_identity'] ==
            dict(device=lock.st_dev, inode=lock.st_ino, owner_uid=lock.st_uid),
            'original native lock inode changed')
    vm_group, service_parent = map(Path, regular(inputs / 'cgroup-paths.txt').read_text().splitlines())
    cgroup = root / 'service-cgroup.json'
    paths = (vm_group, service_parent)
    def check_groups():
        require([stamp(path) for path in paths] == regular(inputs / 'cgroup-identities.txt').read_text().splitlines()
                and cgroup_empty(vm_group), 'original VM or service cgroup changed or VM remains')
    check_groups()
    require(Path(service_cgroup.checked(cgroup)['path']).parent == service_parent,
            'different original service cgroup')
    failure = record(root / 'gate-a-save-result.json')
    accepted = failure['create']
    admission = record(root / 'lifecycle-unload-admission.json')
    starting = record(quotas / 'scenario-starting.json')
    require(admission['identity'] == starting['identity'] == lease
            and admission['boot_id'] == starting['boot_id'] == keeper['boot_id']
            and admission['operator_pid'] == starting['pid']
            and admission['operator_start_time_ticks'] == starting['start_time_ticks']
            and admission['quota_receipt_sha256'] == digest(regular(quotas / 'quota-receipt.json'))
            and failure['kind'] == 'production-gate-a-save' and not failure['complete']
            and failure['cleanup'] == 'unknown-preserved-original-resources-and-host-lease'
            and failure['identity']['candidate']['candidate'] == args.candidate
            and failure['phase'] in ('create', 'create-startup') and 'save_key' not in failure
            and not (root / 'gate-a-intent.json').exists(),
            'original terminal failed pre-Save report required')
    prior = record(args.archive / 'managers.json') if args.resume else None
    roles, live, facts = original_roles(data, root, cgroup, candidate,
        failure['identity']['role_configuration_identity_sha256'], stack, prior=prior)
    if prior is not None:
        facts = prior
    center = record(roles['center'][1], uid=65532)
    host = record(roles['host-0'][1])
    ns = host['native']['namespace']
    require(re.fullmatch(r'[0-9a-f]{16}', ns) and vm_group.name == f'sp-gatea-{ns}-v'
            and service_parent.name == f'sp-gatea-{ns}-s'
            and Path(vm_group).parent == Path('/sys/fs/cgroup')
            and Path(service_parent).parent == Path('/sys/fs/cgroup'), 'foreign original namespace')
    uid = host['native']['uid_base']
    no_uid_processes(range(uid, uid + host['native']['bounded_host']['maintenance']['max_host_slots']))
    no_uid_processes((65532, 65533), allowed=tuple(proc.pid for proc in live.values()))
    require(ns not in run('/usr/sbin/ip', 'netns', 'list'), 'original named netns remains')
    if args.check_capacity:
        host_live_readback(host, root, accepted)
        readiness, available = read_capacity(roles, cgroup, host)
        print(json.dumps(dict(candidate=args.candidate, operation=accepted['key'],
                              capacity='released' if available else 'retained-instance',
                              node=readiness['node'])))
        return 0 if available else 75
    independent = (prior_cleaned_evidence(args.prior_cleaned, args.prior_cleaned_sha256, job, accepted)
                   if args.prior_cleaned is not None else None)
    if args.resume:
        observed = record(args.archive / 'observation.json')
        require(observed['candidate'] == args.candidate and observed['original_create'] == accepted['key']
                and record(args.archive / 'admission.json') == admission, 'foreign archived original acceptance')
        public = record(args.archive / 'public_evidence.json')
        require(independent is None or independent == public['cleaned'], 'original independent prior 200 changed')
    else:
        public = public_evidence(center, accepted, independent)
        readiness, available = read_capacity(roles, cgroup, host)
        write_once(args.archive / 'original-center-readiness.json', readiness)
        require(available, 'original live center still reports charged instance capacity')
    health = host_live_readback(host, root, accepted)
    image = regular(control / 'volume.xfs')
    storage_receipt = record(control / 'storage.json')
    require(image_identity(image) == storage_receipt['image'], 'original XFS backing changed')
    donor, donor_files = verify_donor(alias, projection)
    storage_check = (sys.executable, '-B', '-m', 'tools.single_host_storage', 'check',
                     '--profile', str(inputs / 'physical-profile.json'), '--directory', str(storage),
                     '--capture-settings', str(inputs / 'capture-settings.json'))
    if not args.resume:
        write_once(args.archive / 'storage-before.json', json.loads(run(*storage_check)))
        for name, value in dict(failed_trial=failure, public_evidence=public, host_before=health, managers=facts,
                                storage=storage_receipt, candidate=candidate, projection=projection,
                                installation=record(deployment), quota=quota, admission=admission).items():
            write_once(args.archive / (name + '.json'), value)
        for name in ('blocks.txt', 'inodes.txt', 'state.txt'):
            write_once(args.archive / (name + '.json'), log_window(quotas / name))
        for name in ('gate-a-ready-processes', 'gate-a-ready-host-log', 'gate-a-original-create',
                     'gate-a-create-failure', 'gate-a-create-logs'):
            evidence = root / (name + '.json')
            if evidence.exists():
                original = record(evidence, limit=2 * 1024**2)
                if name == 'gate-a-original-create':
                    require(original['acceptance'] == accepted, 'archived original Create key differs')
                if name == 'gate-a-create-failure':
                    require(original['original_create'] == accepted, 'archived Create failure names another key')
                write_once(args.archive / evidence.name, original)
        activation = archive_logs(args.archive, root, roles, health, accepted,
                              host['native']['bounded_host'].get('console_policy'))
        archive_database(Path(host['native']['database']), args.archive / 'host-before.sqlite')
        write_once(args.archive / 'observation.json', dict(candidate=args.candidate, session=accepted['session'],
            original_create=accepted['key'], public_phase='cleaned', slot_phase='Free',
            vm_cgroup_empty=True, activate_fault_rows=activation['rows'], activation=activation, guest_console_policy=host['native']
            ['bounded_host'].get('console_policy'), physical_teardown=False))
        seal(args.archive, 'before-effects.sha256.json')
    else:
        require(record(args.archive / 'host_before.json') == health, 'original native physical readback changed')
    if not args.settle:
        return
    check_lease(lease)
    check_groups()
    require(host_live_readback(host, root, accepted) == health, 'original readback changed before stop')
    last_lookup = args.archive / 'center-lookup-before-stop.json'
    last_capacity = args.archive / 'center-capacity-before-stop.json'
    if 'center' in live:
        readiness, available = read_capacity(roles, cgroup, host)
        require(available, 'original reserved instance has not returned before stop')
        if not last_lookup.exists():
            latest = public_evidence(center, accepted, public['cleaned'])
            receipt(args.archive, 'center-lookup-before-stop', retain_first_absence(public, latest))
        if not last_capacity.exists():
            receipt(args.archive, 'center-capacity-before-stop', readiness)
    public = record(last_lookup)
    # Existing recovery archives can predate this witness. On resumed work
    # whose center was already stopped the original pre-effects readiness is
    # still sealed and independently audited after exit.
    readiness = record(last_capacity if last_capacity.exists() else args.archive / 'original-center-readiness.json')
    require(node_capacity(readiness, host['inbox']['node']), 'sealed original readiness still held the instance')
    require(set(service_cgroup.observe(cgroup)['pids']) == {proc.pid for proc in live.values()},
            'manager cohort changed before stop')
    stop_role('center', args.archive, live, facts, keeper['boot_id'])
    stop_role('host-0', args.archive, live, facts, keeper['boot_id'])
    archived_center = args.archive / 'center-after.json'
    if archived_center.exists():
        center_audit = record(archived_center, limit=16 * 1024**2)
    else:
        require('redis' in live, 'original Redis unavailable before sealed keyed audit')
        binary, path, uid_center = roles['center']
        center_audit = command(binary, path, cgroup, uid=uid_center, gid=uid_center)
    retirement = center_original_result(center_audit, center, host, accepted, public)
    receipt(args.archive, 'center-after', center_audit)
    receipt(args.archive, 'center-original-result', retirement)
    receipt(args.archive, 'host-after', host_offline_audit(host, roles, cgroup, health, accepted))
    stop_role('redis', args.archive, live, facts, keeper['boot_id'])
    archive_aof(roles['redis'][1], args.archive)
    check_lease(lease)
    check_groups()
    no_uid_processes((65532, 65533, *range(uid, uid + host['native']['bounded_host']['maintenance']['max_host_slots'])))
    require(cgroup_empty(service_parent) and not service_cgroup.observe(cgroup)['pids']
            and ns not in run('/usr/sbin/ip', 'netns', 'list'), 'physical runtime still present')
    receipt(args.archive, 'storage-after', json.loads(run(*storage_check)))
    require(image_identity(image) == storage_receipt['image']
            and verify_donor(alias, projection) == (donor, donor_files), 'teardown asset changed')
    write_once(args.archive / 'service-remove.json', service_cgroup.remove(cgroup))
    service_parent.rmdir()
    vm_group.rmdir()
    run('/usr/bin/umount', str(data))
    require(subprocess.run(('/usr/bin/mountpoint', '-q', str(data)), check=False).returncode == 32,
            'original XFS is still mounted or mountpoint observation failed')
    require(not run('/usr/sbin/losetup', '-j', str(image)).strip() and
            image_identity(image) == storage_receipt['image'], 'original loop remains or image changed')
    image.unlink()
    for path in sorted(donor_files):
        path.unlink()
    donor.rmdir()
    require(stamp(alias) == alias_inode, 'short bind changed before unmount')
    run('/usr/bin/umount', str(alias))
    require(stamp(alias) == alias_base, 'short bind pre-mount inode changed')
    alias.rmdir()
    require(not any(path.exists() for path in (job / 'trial/storage/control/volume.xfs', *paths, alias)),
            'original physical resources remain')
    write_once(args.archive / 'physical-teardown.json', dict(candidate=args.candidate, lease=lease,
        original_managers_exited=True, test_volume_removed=True, trial_cgroups_removed=True))
    stop_keeper(keeper)
    write_once(args.archive / 'keeper-exit.json', keeper)
    seal(args.archive, 'before-lease-release.sha256.json')
    check_lease(lease)
    HostLease(SUPERVISOR, lease).release()
    require(all(not (SUPERVISOR / name).exists() or record(SUPERVISOR / name) != {'e2e': lease}
                for name in ('paused', 'exclusive-host')), 'original lease marker still present')
    write_once(args.archive / 'teardown-verdict.json', dict(candidate=args.candidate, original_lease_released=True))


def stop_keeper(keeper):
    pid = keeper['pid']
    proc = Path('/proc') / str(pid)
    with closing_pidfd(pid) as live:
        require((proc / 'exe').resolve(strict=True) == Path('/usr/bin/sleep')
                and proc.stat().st_uid == 0
                and (proc / 'cmdline').read_bytes().rstrip(b'\0').split(b'\0')
                    == [b'/usr/bin/sleep', b'infinity']
                and original_pid((proc / 'stat').read_text()) == original_pid(keeper['stat'])
                and os.readlink(proc / 'ns/mnt') == keeper['mount_namespace'],
                'original protected namespace keeper changed')
        live.stop()


@contextmanager
def closing_pidfd(pid):
    fd = os.pidfd_open(pid)
    try:
        yield LivePid(pid, fd)
    finally:
        os.close(fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--job', type=Path, required=True)
    parser.add_argument('--candidate', required=True)
    parser.add_argument('--lease', required=True)
    parser.add_argument('--archive', type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--settle', action='store_true')
    mode.add_argument('--check-capacity', action='store_true',
                      help='read original capacity without manual/native locks; 75 if the instance is held')
    parser.add_argument('--resume', action='store_true', help='continue a sealed archive before physical removal')
    parser.add_argument('--prior-cleaned', type=Path, help='independent original owner HTTP 200 Cleaned')
    parser.add_argument('--prior-cleaned-sha256')
    parser.add_argument('--manual-lock-fd', type=int)
    parser.add_argument('--namespace-fd', type=int, help=argparse.SUPPRESS)
    args = parser.parse_args()
    require(os.geteuid() == 0 and args.job.parent == RUNS and re.fullmatch(r'gate-a-[A-Za-z0-9]+', args.job.name)
            and re.fullmatch(r'[0-9a-f]{40}', args.candidate) and re.fullmatch(r'[0-9a-f]{64}', args.lease)
            and (args.check_capacity or (args.archive is not None and args.archive.parent == args.job
                 and re.fullmatch(r'recovery-[A-Za-z0-9-]+', args.archive.name))),
            'exact protected original trial, candidate, lease and fresh archive required')
    require(not args.check_capacity or (not args.resume and args.manual_lock_fd is None
            and args.archive is None and args.prior_cleaned is None),
            'capacity observation uses only the original trial, candidate and lease')
    require((args.prior_cleaned is None) == (args.prior_cleaned_sha256 is None),
            'both prior Cleaned path and SHA-256 are required')
    private_path(args.job, directory=True)
    keeper = record(args.job / 'preserved-mount-namespace.json')
    require(keeper['boot_id'] == BOOT_ID.read_text().strip()
            and re.fullmatch(r'/run/sb\.[A-Za-z0-9]{4}', keeper['alias']), 'original boot or alias changed')
    with ExitStack() as stack:
        lock = None if args.check_capacity else take_lock(
            regular(MANUAL_LOCK, uid=MANUAL_LOCK.stat().st_uid), stack, inherited=args.manual_lock_fd)
        if args.namespace_fd is None:
            proc = Path('/proc') / str(keeper['pid'])
            fd = os.open(proc / 'ns/mnt', os.O_RDONLY)
            stack.callback(os.close, fd)
            require(original_pid((proc / 'stat').read_text()) == original_pid(keeper['stat'])
                    and os.readlink(f'/proc/self/fd/{fd}') == keeper['mount_namespace'],
                    'keeper PID, start ticks or mount namespace changed')
            forwarded = [*sys.argv[1:], '--namespace-fd', str(fd)]
            if lock is not None and args.manual_lock_fd is None:
                forwarded += ['--manual-lock-fd', str(lock)]
            return subprocess.run(('/usr/bin/nsenter', f'--mount=/proc/self/fd/{fd}', '--',
                                   sys.executable, '-B', __file__, *forwarded),
                                  pass_fds=(fd,) if lock is None else (fd, lock), check=False).returncode
        require(os.readlink(f'/proc/self/fd/{args.namespace_fd}') == keeper['mount_namespace'],
                'lost bound original mount namespace descriptor')
        if args.check_capacity:
            return recover(args, keeper, stack)
        if args.resume:
            require(args.settle, '--resume requires --settle')
            private_path(args.archive, directory=True)
            require(not (args.archive / 'service-remove.json').exists(),
                    'physical removal began; keep lease and use original physical receipts')
            check_seal(args.archive, 'before-effects.sha256.json')
        else:
            args.archive.mkdir(mode=0o700)
        try:
            recover(args, keeper, stack)
        except Exception as error:
            # Keep the exact lease on a partial failure; marking cleanup safe
            # requires the actual last receipt, not the outer process exit.
            write_once(args.archive / f'recovery-error-{time.time_ns()}.json',
                       dict(error=type(error).__name__, detail=str(error) if type(error) is ValueError else None))
            print('Original recovery incomplete; inspect the private archive.', file=sys.stderr)
            return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
