"""Run one physical B capture, material transfer, and cold guest restore over vsock."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import stat
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

RUNTIME = {'runtime_id': 'b-probe-vm', 'generation': 1}
BUDGET = 192 * 1024**2
TARGET = {'session_id': 'b-probe', 'kind': 'session', 'target_id': 'b-probe', 'generation': 1}
CAPTURE = dict(RUNTIME, kind='capture', operation_id='capture-b', checkpoint_id='b-probe',
               target=TARGET, scope='training-workspace', max_material_bytes=BUDGET)
REJECTIONS = {'no-vsock', 'module-abi-mismatch', 'criu-check-failed', 'criu-restore-unavailable', 'deltafs-capture-unavailable',
              'deltafs-continuous-capture-unavailable'}
SUPERVISOR = Path('/var/lib/sandproof-ci/supervisor')
LEASE_OBSERVER = '/opt/sandproof-checkpoint-observer/observe'
ORIGINAL_OPERATION = {'deployment': 'b-probe', 'owner': '1', 'window': 1, 'sequence': 1}


class Rejected(ValueError):
    def __init__(self, reason):
        super().__init__(reason)
        self.reason = reason


def need(condition, reason):
    if not condition:
        raise ValueError(reason)


def guest_reply(value):
    if value.get('status') == 'rejected' and value.get('reason') in REJECTIONS:
        raise Rejected(value['reason'])
    need(value.get('status') == 'ok', 'fixture response unavailable')
    return value


def check_content(b, c, before, after):
    for row, step, marker in ((b, 12, 'twelve'), (c, 20, 'twenty'),
                              (before, 12, 'twelve'), (after, 13, 'twelve')):
        need(row['counter'] == row['offset'] == step and row['file'] == marker
             and row['nonce'] == b['nonce'], 'RAM, open descriptor or file content mismatch')
    for first, last in ((b, c), (before, after)):
        need((first['pid'], first['start_ticks']) == (last['pid'], last['start_ticks']),
             'workload did not continue in the same process')


def material_plan(records, source):
    manifest = json.dumps(dict(checkpoint=CAPTURE['checkpoint_id'], scope=CAPTURE['scope'],
                               operation=ORIGINAL_OPERATION, source=source, physical_parents=[],
                               files=records), separators=(',', ':')).encode()
    plan = dict(CAPTURE, kind='prepare', operation_id='prepare-b', candidate_id='restored-b',
                target=dict(TARGET, generation=2), material_sha256=hashlib.sha256(manifest).hexdigest())
    return plan, manifest


class Vsock:
    def __init__(self, path):
        from tools.hot_fanout import service
        self.path, self.service = path, service

    @contextmanager
    def open(self, port, message, timeout):
        end = time.monotonic() + timeout
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.settimeout(timeout)
            sock.connect(str(self.path))
            sock.sendall(f'CONNECT {port}\n'.encode())
            line = bytearray()
            while len(line) < 16 and not line.endswith(b'\n'):
                line.extend(self.service._read_exact(sock, 1, end))
            need(re.fullmatch(rb'OK [1-9][0-9]{0,9}\n', line), 'fixture vsock handshake unavailable')
            self.service._write_frame(sock, message)
            yield sock, end

    def call(self, port, message, timeout=45):
        with self.open(port, message, timeout) as (sock, end):
            return self.service._read_frame(sock, end)

    def export(self, ordinal, record, path):
        message = dict(operation='checkpoint_material_read', version=1, plan=CAPTURE, ordinal=ordinal)
        with self.open(770, message, 90) as (sock, end), path.open('xb') as out:
            need(self.service._read_frame(sock, end)
                 == dict(status='stream', plan=CAPTURE, ordinal=ordinal, file=record),
                 'unexpected original material stream')
            copied = hashlib.sha256()
            pending = record['bytes']
            while pending:
                chunk = self.service._read_exact(sock, min(256 * 1024, pending), end)
                out.write(chunk)
                copied.update(chunk)
                pending -= len(chunk)
            sock.settimeout(self.service._remaining(end))
            need(sock.recv(1) == b'' and list(copied.digest()) == record['sha256'],
                 'material checksum or end-of-stream mismatch')
            out.flush()
            os.fsync(out.fileno())

    def import_b(self, plan, manifest, source, paths):
        message = dict(operation='checkpoint_material_import', version=1, plan=plan,
                       original_operation=ORIGINAL_OPERATION, original_source=source)
        with self.open(770, message, 90) as (sock, end):
            sock.sendall(len(manifest).to_bytes(4, 'big') + manifest)
            for path in paths:
                with path.open('rb') as stream:
                    for chunk in iter(lambda: stream.read(256 * 1024), b''):
                        sock.settimeout(self.service._remaining(end))
                        sock.sendall(chunk)
            sock.shutdown(socket.SHUT_WR)
            need(self.service._read_frame(sock, end) == {'status': 'imported', 'plan': plan},
                 'restoring guest did not accept the saved material bytes')


def write_witness(output, name, value):
    # Save immediately at the original observation point. A later rejection
    # must not replace this witness with observations from a restored guest.
    raw = (json.dumps(value, separators=(',', ':')) + '\n').encode()
    need(len(raw) <= 64 * 1024, 'original witness exceeds approved bound')
    with (output / name).open('xb') as sink:
        sink.write(raw)
        sink.flush()
        os.fsync(sink.fileno())
    fd = os.open(output, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    return {'file': name, 'sha256': hashlib.sha256(raw).hexdigest()}


def exercise(client, output, report):
    from tools.hot_fanout.checkpoint_material import _size

    def fixture(action, **values):
        value = client.call(771, dict(action=action, **values), timeout=90)
        if 'retire_failure' in value:
            report['retire_failure'] = value['retire_failure']
        if 'criu_check' in value:
            report['criu_check'] = value['criu_check']
        return guest_reply(value)

    def call(op, plan):
        return client.call(770, dict(version=1, operation=f'checkpoint_{op}', plan=plan), timeout=90)

    report['phase'] = 'vsock'
    source = fixture('start')
    report['source_before'] = write_witness(output, 'source-before.json',
        dict(plan=CAPTURE, process=source['process'], before=source['before']))
    need(client.call(770, dict(version=1, operation='checkpoint_probe', runtime=RUNTIME))
         == dict(version=1, status='available', runtime=RUNTIME), 'checkpoint protocol unavailable')
    report['phase'] = 'capture'
    captured = call('capture', CAPTURE)
    need(captured.get('status') == 'captured' and captured.get('plan') == CAPTURE,
         'original capture outcome unknown')
    receipt = captured['receipt']
    need(receipt['checkpoint_id'] == CAPTURE['checkpoint_id'] and receipt['workspace'] == '/work'
         and receipt['process'] == source['process'],
         'capture receipt refers to another workload')
    report['capture_receipt'] = write_witness(output, 'capture-receipt.json', captured)
    report['phase'] = 'export'
    records = receipt['files']
    _size(records, BUDGET)
    paths = [output / (row['name'] + '.ext4') for row in records]
    for ordinal, (record, path) in enumerate(zip(records, paths, strict=True)):
        client.export(ordinal, record, path)
    plan, manifest = material_plan(records, receipt['process'])
    with (output / 'manifest.json').open('xb') as stream:
        stream.write(manifest)
        stream.flush()
        os.fsync(stream.fileno())
    fd = os.open(output, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    report.update(material=records, manifest_sha256=plan['material_sha256'])
    report['phase'] = 'retire-source'
    retired = fixture('retire-source')
    need(retired['source_gone'] is True and retired['guest_export_gone'] is True,
         'source or original guest material still exists')
    report['retire_steps'] = retired['retire_steps']
    report['continuity'] = retired['continuity']
    report['phase'] = 'import'
    client.import_b(plan, manifest, receipt['process'], paths)
    need(call('material_observe', plan) == dict(plan=plan, status='imported'),
         'original import cannot be observed')
    report['phase'] = 'restore'
    report['criu_restore'] = 'prepare-requested'
    try:
        prepared = call('prepare', plan)
        if prepared.get('status') != 'prepared':
            try:
                fixture('restore-status', plan=plan)
            except Rejected as error:
                if error.reason == 'criu-restore-unavailable':
                    report['criu_restore'] = 'tool-failed'
                raise
            raise ValueError('original restore outcome unknown')
        need(prepared['plan'] == plan and prepared['receipt']['material_sha256'] == plan['material_sha256'],
             'prepared candidate provenance mismatch')
        report['criu_restore'] = 'prepared'
        witness = fixture('observe-restored', plan=plan, process=prepared['receipt']['process'])
        check_content(source['before'], retired['after'], witness['before'], witness['after'])
        report['criu_restore'] = 'workload-verified'
        report['content'] = dict(b=source['before'], c=retired['after'],
                                 restored=witness['before'], next=witness['after'])
    finally:
        need(call('discard', plan) == dict(version=1, plan=plan, status='discarded'),
             'candidate cleanup unknown')
    report['phase'] = 'complete'


def startup_event(data):
    for line in data.splitlines():
        if line == b'SP_CHECKPOINT_B_READY':
            return True
        if line.startswith(b'SP_CHECKPOINT_B_REJECT '):
            reason = line.split()[-1].decode('ascii', errors='replace')
            if reason in REJECTIONS:
                raise Rejected(reason)
    return False


def serial_record(data, prefix):
    rows = [line[len(prefix):] for line in data.splitlines() if line.startswith(prefix)]
    if len(rows) != 1 or len(rows[0]) > 8192:
        return None
    try:
        value = json.loads(rows[0])
    except (ValueError, UnicodeError):
        return None
    return value if type(value) is dict else None


def serial_check(data):
    return serial_record(data, b'SP_CHECKPOINT_B_CRIU_CHECK ')


def wait_ready(serial, timeout):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        with serial.open('rb') as log:
            if startup_event(log.read(1024 * 1024 + 1)):
                return
            need(log.tell() <= 1024 * 1024, 'fixture startup console exceeded bound')
        time.sleep(.05)
    raise TimeoutError('exact fixture did not reach its startup boundary')


def lease_observation(state, lease):
    need(state == SUPERVISOR and os.geteuid() != 0,
         'physical probe requires the fixed root supervisor and a non-root fixture user')
    observed = subprocess.run(['/usr/bin/sudo', '-n', '--', LEASE_OBSERVER, lease],
                              capture_output=True, timeout=8)
    need(observed.returncode == 0 and len(observed.stdout) <= 4096,
         'live original root supervisor lease unavailable')
    value = json.loads(observed.stdout)
    need(type(value) is dict
         and set(value) == {'scope', 'lease', 'directory', 'admission_lock', 'markers', 'boot_id'}
         and value['scope'] == 'original-root-supervisor' and value['lease'] == lease
         and set(value['markers']) == {'paused', 'exclusive-host'}
         and value['boot_id'] == Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
         'unexpected original supervisor observation')
    for identity in (value['directory'], value['admission_lock'], *value['markers'].values()):
        need(type(identity) is list and len(identity) in (5, 9)
             and all(type(field) is int for field in identity) and identity[3] == 0,
             'supervisor observation lacks root file identities')
    return value


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--plan', action='store_true')
    parser.add_argument('--vsock', type=Path)
    parser.add_argument('--output', type=Path)
    parser.add_argument('--serial', type=Path, help='private test-only Firecracker console from this boot')
    parser.add_argument('--ci-state-root', type=Path)
    parser.add_argument('--lease', help='existing supervisor HostLease identity')
    parser.add_argument('--image-sha256', help='approved prepared guest image digest')
    args = parser.parse_args(argv)
    if args.plan:
        print(json.dumps(dict(capture=CAPTURE, checkpoint_port=770, fixture_port=771,
                              phases=['vsock', 'capture', 'export', 'retire-source',
                                      'import', 'restore', 'complete']), indent=2))
        return 0
    if not (args.vsock and args.output and args.ci_state_root and args.serial
            and re.fullmatch('[0-9a-f]{64}', args.lease or '')
            and re.fullmatch('[0-9a-f]{64}', args.image_sha256 or '')):
        parser.error('run requires the owned UDS, output, existing lease and approved image digest')
    from tools.system_acceptance import private_path
    need(args.ci_state_root == SUPERVISOR and os.geteuid() != 0,
         'physical probe requires the fixed root supervisor and a non-root fixture user')
    need(args.vsock.is_absolute() and args.vsock.name == 'b.sock', 'exact fixture UDS path required')
    # Socket and output are private to this already admitted fixture.
    private_path(args.vsock.parent, directory=True)
    serial = private_path(args.serial)
    need(serial.parent == args.vsock.parent, 'socket and console must belong to the same fixture boot')
    os.umask(0o077)
    need(args.output.is_absolute() and args.output.parent.resolve(strict=True) == args.output.parent,
         'canonical fixture output required')
    private_path(args.output.parent, directory=True)
    args.output.mkdir(mode=0o700)
    report = dict(scope='physical-single-guest-cold-material', image_sha256=args.image_sha256,
                  status='inconclusive', phase='startup', criu_restore='not-started')
    try:
        before = lease_observation(args.ci_state_root, args.lease)
        try:
            wait_ready(serial, 90)
            socket_info = args.vsock.lstat()
            need(args.vsock.resolve(strict=True) == args.vsock and stat.S_ISSOCK(socket_info.st_mode)
                 and socket_info.st_uid == os.geteuid(), 'original Firecracker socket required')
            exercise(Vsock(args.vsock), args.output, report)
            report['status'] = 'physical-success'
        except Rejected as error:
            report.update(status='rejected', reason=error.reason)
        finally:
            after = lease_observation(args.ci_state_root, args.lease)
            need(before == after, 'original supervisor lease changed during fixture')
            # Retain provenance without repeating the live lease identity in output.
            report['lease_observation'] = {key: value for key, value in after.items() if key != 'lease'}
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        report.update(status='inconclusive')
        report['error'] = type(error).__name__
    if 'criu_check' not in report or (report['phase'] == 'retire-source' and 'retire_failure' not in report):
        try:
            with serial.open('rb') as log:
                data = log.read(1024 * 1024)
            for key, found in (
                ('criu_check', serial_check(data)),
                ('retire_failure', serial_record(data, b'SP_CHECKPOINT_B_RETIRE ')),
            ):
                if found is not None:
                    report.setdefault(key, found)
        except OSError:
            pass
    with (args.output / 'result.json').open('x') as stream:
        json.dump(report, stream, indent=2)
        stream.write('\n')
    print(json.dumps(report))
    return {'physical-success': 0, 'rejected': 2, 'inconclusive': 1}[report['status']]


if __name__ == '__main__':
    raise SystemExit(main())
