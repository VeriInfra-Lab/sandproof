"""Review one exact Gate C member mode and the original stopped runtime."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
import hashlib
import json
import sqlite3
from contextlib import closing
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _gate_c_inflight_upload import INFLIGHT_MODE, verify_upload
from _gate_c_history_retirement import GATE_C_MODES, HISTORY_MODES, history_keeps_active_members, verify_history
from tools.system_acceptance import digest, json_file, private_path
from lifecycle_unload_runtime import checked_file
from training_checkpoint_acceptance import checkpoint_process, content, require
from training_checkpoint_gate_c import verify_sdk_resume_ack


def verify_idle_new_branch(run, recovery, summary):
    child = recovery['new_branch']
    parent = recovery['parent']
    paths = [private_path(run/name) for name in (
        'gate-c-idle-unloaded.json', 'gate-c-new-saved-b.json', 'gate-c-new-fork-ready.json',
        'gate-c-new-save-intent.json', 'gate-c-new-fork-intent.json',
    )]
    idle, saved, ready, save_intent, fork_intent = (json_file(path, limit=4*1024**2) for path in paths)
    require(recovery['unloaded_branch_operations'] == idle['branch_operations'] == 0
            and idle['unload'] == recovery['unload']['key']
            and re.fullmatch(r'[0-9a-f]{64}', idle['authority']['sha256']),
            'idle recovery lacks the original zero-member Unloaded observation')
    adoption = saved['adoption']
    save_result = saved['result']['outcome']
    require(save_result['state'] == 'ready' and save_result['completion']['kind'] == 'saved'
            and save_result['completion']['checkpoint']['captured'] == child['execution']
            and save_result['completion']['checkpoint']['checkpoint'] == child['checkpoint'],
            'saved result does not report the original resumed capture')
    require(child['save'] == saved['result']['operation'] == adoption['operation'] == save_intent['operation']
            and save_intent['request'] == saved['request']
            and child['checkpoint'] == adoption['checkpoint'] != summary['host_adoption']['checkpoint']
            and child['manifest'] == adoption['manifest_sha256'] != summary['host_adoption']['manifest_sha256']
            and saved['request']['action']['expected']['execution'] == child['execution']
            and child['execution']['session'] == recovery['resume']['session']
            and child['save']['sequence'] > recovery['resume']['key']['sequence']
            and child['fork']['sequence'] > child['save']['sequence']
            and child['fork'] == ready['operation'] == fork_intent['operation']
            and fork_intent['request']['action'] == dict(kind='fork', count=1,
                source=dict(kind='checkpoint', checkpoint=child['checkpoint']))
            and child['reader'] == ready['reader'] and child['reader']['completed'] == 1
            and child['closed'] is True and child['settlement']['historical_executions'] == 0,
            'new Save/Fork or original Close is not bound to the resumed idle parent')
    endpoint = ready['result']['outcome']['completion']
    [route] = endpoint['branches']
    require(endpoint['kind'] == 'forked' and route['execution']['target']['branch'] == child['branch']
            and route['execution']['session'] == child['execution']['session']
            and route['execution']['incarnation'] == child['execution']['incarnation']
            and content(saved['parent'], 21, 'twenty') == content(parent['after'], 21, 'twenty')
            and checkpoint_process(child['before'], 21, 'twenty') == checkpoint_process(saved['parent'], 21, 'twenty')
            and content(child['before'], 21, 'twenty') == content(child['after'], 22, 'twenty')
            and child['defaults'] == parent['defaults'] and child['system'] == parent['system']
            and child['home'] == parent['home'],
            'new branch did not preserve the resumed parent memory, FD, files and SDK boundary')
    require(re.fullmatch(r'[0-9a-f]{64}', child['manifest']), 'invalid new B manifest digest')
    database = private_path(run/'db/controller.db')
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True, timeout=2)) as connection:
        [record] = connection.execute(
            'SELECT operation, plan, digest, phase FROM host_checkpoint_material WHERE checkpoint=?',
            (child['checkpoint'],)).fetchall()
        [reader] = connection.execute(
            'SELECT binding, finished FROM host_checkpoint_material_reader WHERE checkpoint=?',
            (child['checkpoint'],)).fetchall()
    require(json.loads(record[0]) == child['save'] and record[1] == adoption['manifest_utf8'].encode()
            and record[2].hex() == child['manifest'] and record[3] == 2
            and hashlib.sha256(reader[0]).hexdigest() == ready['reader']['reader_binding_sha256'] and reader[1] == 1,
            'independent SQLite no longer has the exact adopted new B and settled reader')
    material = private_path(run/'checkpoint-materials'/('adopted-' + child['manifest']), directory=True)
    rows = adoption['plan']['files']
    require({item.name for item in material.iterdir()} == {str(index) for index in range(len(rows))},
            'new B lost its exact physical material inventory')
    for index, row in enumerate(rows):
        proof = checked_file(material/str(index), row['bytes'], mode=0o400)
        require(proof['bytes'] == row['bytes'] and proof['sha256'] == row['sha256'],
                'new B physical bytes differ after original resource settlement')
    return paths


def verify(run, stopped, candidate, lease, mode):
    run = private_path(run, directory=True)
    summary_path = private_path(run/'gate-c-result.json')
    kind = 'history' if mode in HISTORY_MODES else ('idle' if mode == 'idle' else 'branch')
    recovery_path = private_path(run/f'gate-c-{kind}-recovery.json')
    stopped_path = private_path(stopped)
    summary, recovery, terminal = (json_file(path, limit=4*1024**2)
                                   for path in (summary_path, recovery_path, stopped_path))
    require(summary['kind'] == 'production-gate-c' and summary['scope'] == 'training-whole-root-v1' and summary['mode'] == mode
            and summary['identity']['candidate']['candidate'] == candidate
            and summary['complete'] is True and summary['phase'] == 'complete'
            and summary['cleanup'] == 'product-gc-settled-exact-runtime-free-managers-exited'
            and summary['saved_material_retained'] is True and summary['gate_c'] == recovery
            and summary['host_lease_identity'] == terminal['host_lease_identity'] == lease
            and terminal['physical_audit'] == 'Free'
            and terminal['original_vmm_exited'] is terminal['managers_exited'] is True,
            'exact candidate or original physical stop is unresolved')
    physical, running, parent = (recovery[field] for field in ('unload_facts', 'running', 'parent'))
    old, new = physical['original_position']['binding'], running['context']['binding']
    require(recovery['mode'] == mode and recovery['manager_restart']['redis_preserved'] is True
            and recovery['unload']['key'] != recovery['resume']['key']
            and recovery['unload']['session'] == recovery['resume']['session'] == running['session']
            and physical['original_source_exited'] is physical['original_helper_exited'] is True
            and physical['position_phase'] == 'Free' and new['generation'] > old['generation']
            and parent['original_source_exited'] is parent['old_credential_closed'] is True
            and parent['management'] == dict(version=1, status='available',
                runtime=dict(runtime_id=running['source']['resource_id'], generation=new['generation']))
            and parent['defaults']['uid'] > 0
            and (parent['defaults']['user'], parent['defaults']['workdir']) == ('ubuntu', '/home/ubuntu')
            and re.fullmatch(r'gate-c-[a-f0-9]{32}', parent['home'])
            and parent['home_path'].startswith('/home/ubuntu/')
            and parent['system']['tree_installed'] is True and parent['system']['sdk_read_write_agreed'] is True
            and content(parent['before'], 20, 'twenty') == content(parent['after'], 21, 'twenty'),
            'missing clean old VMM exit, new 770 generation or parent SDK continuation')
    prior = recovery['manager_restart']['original_unload_operation']['sdk_renewal']
    sdk = parent['sdk_execution']
    verify_sdk_resume_ack(sdk, recovery['resume'], recovery['resumed_version'], prior, parent['sdk_ack'])
    before_destroy = summary['pre_destroy_running']
    require(before_destroy['session'] == recovery['resume']['session']
            and before_destroy['operation'] == sdk['operation']
            and before_destroy['current_version'] == sdk['current_version']
            and before_destroy['phase'] == 'running'
            and before_destroy['unload_outcome'] is before_destroy['create_refusal'] is None,
            'last public read before Destroy did not confirm the original resumed parent')
    paths = [summary_path, recovery_path, stopped_path]
    if mode == 'idle':
        paths.extend(verify_idle_new_branch(run, recovery, summary))
    elif mode in HISTORY_MODES:
        paths.extend(verify_history(run, recovery, summary))
    if mode in ('retain-both', 'revoke-one', INFLIGHT_MODE) or history_keeps_active_members(mode):
        retained, revoked, members = (recovery[field] for field in
                                      ('retained_members', 'revoked_members', 'member_witnesses'))
        require((len(retained), len(revoked)) == ((1, 1) if mode == 'revoke-one' else (2, 0))
                and len(set(retained + revoked)) == 2 and set(members) == set(retained)
                and recovery['old_credentials_closed'] is True
                and recovery['branch_settlement']['historical_executions'] == 0,
                'missing original retained/revoked membership or exact branch settlement')
        markers = set()
        for member in members.values():
            value = member['value']
            counter = 14 if mode == INFLIGHT_MODE and value == 'gate-c-original-1' else 12
            require(re.fullmatch(r'gate-c-original-[01]', value)
                    and member['home'] == parent['home'] and member['defaults'] == parent['defaults']
                    and member['system']['tree_installed'] is False
                    and member['system']['sdk_read_write_agreed'] is True
                    and content(member['before'], counter, 'twelve') == content(member['after'], counter + 1, 'twelve'),
                    'retained member failed whole-root SDK continuation')
            if mode == INFLIGHT_MODE:
                require(member['pre_freeze'] == member['before'],
                        'stock SDK member identity or FD changed across whole-machine Resume')
            markers.add(value)
        require(len(markers) == len(retained), 'retained members share one file witness')
        if mode == INFLIGHT_MODE:
            upload = recovery['inflight_upload']
            require([upload['branch'], upload['sibling']] == retained,
                    'SDK upload and sibling do not bind the original retained roster')
            verify_upload(upload, old, new)
        if history_keeps_active_members(mode):
            require(recovery['member_source'] == recovery['history']['resumed']['survivor']['checkpoint']
                    and recovery['member_source'] != recovery['history']['victim']['checkpoint']['checkpoint'],
                    'active members did not continue from the original surviving B')
    return dict(candidate=candidate, host_lease_identity=lease, mode=mode, product_settlement=True,
                physical_slot='Free', lease_release_verified=False,
                original_receipts={str(path):digest(path) for path in paths})


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--run', type=Path, required=True)
    parser.add_argument('--stopped', type=Path, required=True)
    parser.add_argument('--candidate', required=True)
    parser.add_argument('--lease', required=True)
    parser.add_argument('--mode', choices=GATE_C_MODES, required=True)
    args = parser.parse_args(argv)
    print(json.dumps(verify(args.run, args.stopped, args.candidate, args.lease, args.mode), sort_keys=True))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
