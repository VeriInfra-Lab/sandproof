"""Gate B public Delete with an already admitted original material reader."""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import signal
import time

from _training_checkpoint_routes import path_id
from lifecycle_unload_runtime import open_original_candidate_pidfd, original_process, remaining
from lifecycle_unload_scenario import PREFIX
from tools.system_acceptance import write_once
from training_checkpoint_acceptance import content, require
from training_checkpoint_gate_b import close_branches, replay
from training_checkpoint_whole_root import sdk_defaults


def reader(store, checkpoint, key):
    def read(conn):
        rows = conn.execute(
            'SELECT operation, binding, finished FROM host_checkpoint_material_reader '
            'WHERE checkpoint=? LIMIT 2', (checkpoint,)).fetchall()
        if not rows:
            return None
        [(operation, binding, finished)] = rows
        work = json.loads(binding)
        work = work.get('work', work)
        require(json.loads(operation) == work['operation'] == key
                and work['node'] == store.node and work['material']['checkpoint'] == checkpoint,
                'SQLite reader is not the sole original Fork')
        return dict(work=work, binding_sha256=hashlib.sha256(binding).hexdigest(),
                    finished=finished)
    return store.host(read)


@contextmanager
def hold_original_host(processes, role, client, store):
    require(processes.observe()['host-0'] == role, 'private host role changed before the reader hold')
    source = dict(role, boot_id=Path('/proc/sys/kernel/random/boot_id').read_text().strip())
    status = Path('/proc') / str(role['pid']) / 'stat'

    def state():
        return status.read_text().rsplit(')', 1)[1].split()[0]

    require(state() not in ('T', 't'), 'private host is already stopped by another authority')
    descriptor = open_original_candidate_pidfd(source)
    deadlines = client.deadline, store.deadline
    stopped = False
    try:
        client.deadline = store.deadline = min(*deadlines, time.monotonic() + 5)
        signal.pidfd_send_signal(descriptor, signal.SIGSTOP)
        stopped = True
        while state() != 'T':
            time.sleep(min(.01, remaining(store.deadline)))
        require(original_process(source, pidfd=descriptor), 'original host did not stay stopped')
        yield source
        require(state() == 'T' and original_process(source, pidfd=descriptor),
                'private host hold changed before release')
    finally:
        try:
            if stopped:
                signal.pidfd_send_signal(descriptor, signal.SIGCONT)
        finally:
            client.deadline, store.deadline = deadlines
            os.close(descriptor)


def exercise_delete_shared(runtime, saved, output):
    client, routes, store = saved.client, saved.routes, saved.store
    checkpoint = saved.checkpoint['checkpoint']
    checkpoint_path = PREFIX + '/checkpoints/' + path_id(checkpoint)
    original = saved.bundle['redis']['record']
    adopted = original['progress']['disposition']
    root = Path(runtime.scope_profile['root']) / ('adopted-' + saved.adopted['manifest_sha256'])
    processes = runtime.services.processes
    role = processes.observe()['host-0']
    source = dict(kind='checkpoint', checkpoint=checkpoint)

    def request(action):
        client.sequence += 1
        return routes.request(client.sequence, action)

    fork = request(dict(kind='fork', source=source, count=1))
    fork_key = routes.key(fork)
    write_once(output / 'fork-intent.json', dict(operation=fork_key, request=fork))
    routes.submit(fork)
    while (live := reader(store, checkpoint, fork_key)) is None:
        time.sleep(min(.01, remaining(store.deadline)))
    require(live['finished'] == 0 and live['work']['material']['manifest'] == adopted['manifest']
            and live['work']['material']['adoption'] == adopted['adoption'],
            'missed the original unfinished reader or its B identity')

    delete = request(dict(kind='delete', checkpoint=checkpoint))
    delete_key = routes.key(delete)
    denied = request(dict(kind='fork', source=source, count=1))
    denied_key = routes.key(denied)
    write_once(output / 'delete-intent.json', dict(operation=delete_key, request=delete))
    with hold_original_host(processes, role, client, store) as held_role:
        require(reader(store, checkpoint, fork_key) == live,
                'original reader left the hold before the public Delete')
        write_once(output / 'reader-pinned.json', dict(host=held_role, reader=live))
        routes.submit(delete)
        deleted = routes.wait(delete)
        require(deleted['outcome'] == dict(state='ready', completion=dict(kind='deleted', checkpoint=checkpoint)),
                'public Delete did not reach the original ready/deleted')
        require(client.call('GET', checkpoint_path, key=client.owner_key)[0] == 404,
                'logical Delete left B visible')
        status = client.call('POST', routes.path(denied), key=client.owner_key, body=denied)[0]
        require(status == 404 and client.call('GET', routes.query_path(denied), key=client.owner_key)[0] == 404,
                'logical Delete accepted a fresh reader')
        rows = store.state()['records']
        [saved_row] = [row for row in rows if row['plan']['operation'] == saved.key]
        [fork_row] = [row for row in rows if row['plan']['operation'] == fork_key]
        require(saved_row['deletion']['operation'] == delete_key
                and saved_row['deletion']['request'] == delete
                and saved_row['progress']['disposition'] == adopted and saved_row.get('retirement') is None
                and fork_row['plan']['request'] == fork and fork_row.get('reader_release') is None
                and not any(row['plan']['operation'] == denied_key for row in rows),
                'Delete lost the retained material charge or changed the admitted reader')
        authority = store.last_read
        require(reader(store, checkpoint, fork_key) == live,
                'reader completed before the held Delete evidence was read')
        inode = root.lstat()
        require(dict(device=inode.st_dev, inode=inode.st_ino) == saved.adopted['seal']['directory'],
                'logical Delete displaced the original charged material')
        write_once(output / 'deleted-while-pinned.json', dict(
            delete=deleted, new_reader=dict(operation=denied_key, request=denied, status=status),
            authority=authority, reader=live, material_charge=saved_row['plan']['allocation']['storage_bytes']))

    ready = routes.wait(fork)
    result = ready['outcome']
    require(result['state'] == 'ready' and result['completion']['kind'] == 'forked',
            'Delete disrupted the exact admitted Fork')
    [branch] = result['completion']['branches']
    preparation = store.read_work(checkpoint, saved.adopted['manifest_sha256'], fork_key, 1)
    center = store.center(fork_key, fork, ready)
    require(preparation['completed'] == 1 and preparation['evidence'] == center['prepared']
            and preparation['reader_binding_sha256'] == live['binding_sha256'],
            'admitted reader completion differs from its original preparation')
    expected_permit = dict(saving_operation=saved.key, host=store.node, checkpoint=checkpoint,
                           manifest=adopted['manifest'], adoption=adopted['adoption'],
                           cutoff=dict(kind='deleted', operation=delete_key))
    while True:
        rows = store.state()['records']
        [saved_row] = [row for row in rows if row['plan']['operation'] == saved.key]
        [fork_row] = [row for row in rows if row['plan']['operation'] == fork_key]
        retired = saved_row.get('retirement')
        if retired and retired.get('evidence') is not None:
            break
        time.sleep(min(.05, remaining(store.deadline)))
    release = fork_row.get('reader_release')
    require(retired['permit'] == expected_permit and retired['released_bytes'] == saved.adopted['adopted_bytes']
            and release is not None and release['operation'] == fork_key
            and release['checkpoint'] == checkpoint and release['manifest'] == adopted['manifest']
            and release['adoption'] == adopted['adoption'] and any(release['evidence'])
            and not os.path.lexists(root),
            'last original reader did not permit exact material retirement')
    authority = store.last_read

    def retirement(conn):
        [row] = conn.execute(
            'SELECT binding, removed FROM host_checkpoint_material_retirement WHERE checkpoint=?',
            (checkpoint,)).fetchall()
        binding, removed = row
        require(json.loads(binding) == expected_permit and removed == 1,
                'original SQLite retirement receipt differs')
        return hashlib.sha256(binding).hexdigest()

    host_retirement = store.host(retirement)
    require(client.call('POST', routes.path(denied), key=client.owner_key, body=denied)[0] == 404
            and client.call('GET', routes.query_path(denied), key=client.owner_key)[0] == 404
            and store.read_work(checkpoint, saved.adopted['manifest_sha256'], denied_key, 0)['readers'] == 0,
            'fresh reader appeared after the original reference settled')
    sdk = client.sdk_branch(branch['execution']['target']['branch'])
    defaults = sdk_defaults(sdk)
    before = saved.workload.observe(sdk)
    after = saved.workload.observe(sdk, 1)
    require(content(before, 12, 'twelve') == content(after, 13, 'twelve')
            and before['nonce'] == saved.b['nonce'], 'admitted branch lost B after last reference release')
    require(routes.submit(delete) == {'operation': delete_key} and routes.wait(delete) == deleted,
            'Delete replay changed after physical retirement')
    changed = dict(delete, action=dict(kind='delete', checkpoint=checkpoint + '-other'))
    require(client.call('POST', routes.path(changed), key=client.owner_key, body=changed)[0] == 409
            and routes.wait(delete) == deleted, 'altered Delete replay replaced original result')
    replay(routes, client, fork, ready)
    close_branches(client, saved.workload, [branch], output, check_detail=False)
    settlement = store.finish_branches(fork_key)
    evidence = dict(fork=ready, reader=preparation, reader_release=release,
                    retirement=retired, host_retirement_sha256=host_retirement,
                    authority=authority, before=before, after=after, defaults=defaults, settlement=settlement)
    write_once(output / 'reference-released.json', evidence)
    return evidence
