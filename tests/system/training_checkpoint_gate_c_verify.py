"""Review one exact Gate C member mode and the original stopped runtime."""
import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from tools.system_acceptance import digest, json_file, private_path
from training_checkpoint_acceptance import content, require


def verify(run, stopped, candidate, lease, mode):
    run = private_path(run, directory=True)
    summary_path = private_path(run/'gate-c-result.json')
    recovery_path = private_path(run/('gate-c-idle-recovery.json' if mode == 'idle'
                                     else 'gate-c-branch-recovery.json'))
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
    sdk = parent['sdk_execution']
    resume_key, sdk_key = recovery['resume']['key'], sdk['operation']
    require((sdk['current_version'] == recovery['resumed_version'] and sdk_key == resume_key)
            or (sdk['current_version'] == recovery['resumed_version'] + 1
                and sdk_key == dict(resume_key, window=2, sequence=sdk_key['sequence'])
                and sdk_key['sequence'] > resume_key['sequence']),
            'parent SDK connection did not preserve the original operation or its exact renewal')
    if mode == 'idle':
        require(type(recovery['branch_operations']) is int and recovery['branch_operations'] == 0,
                'idle device evidence includes branch operations')
    else:
        retained, revoked, members = (recovery[field] for field in
                                      ('retained_members', 'revoked_members', 'member_witnesses'))
        require((len(retained), len(revoked)) == ((2, 0) if mode == 'retain-both' else (1, 1))
                and len(set(retained + revoked)) == 2 and set(members) == set(retained)
                and recovery['old_credentials_closed'] is True
                and recovery['branch_settlement']['historical_executions'] == 0,
                'missing original retained/revoked membership or exact branch settlement')
        markers = set()
        for member in members.values():
            value = member['value']
            require(re.fullmatch(r'gate-c-original-[01]', value)
                    and member['home'] == parent['home'] and member['defaults'] == parent['defaults']
                    and member['system']['tree_installed'] is False
                    and member['system']['sdk_read_write_agreed'] is True
                    and content(member['before'], 12, 'twelve') == content(member['after'], 13, 'twelve'),
                    'retained member failed whole-root SDK continuation')
            markers.add(value)
        require(len(markers) == len(retained), 'retained members share one file witness')
    return dict(candidate=candidate, host_lease_identity=lease, mode=mode, product_settlement=True,
                physical_slot='Free', lease_release_verified=False,
                original_receipts={str(path):digest(path) for path in (summary_path, recovery_path, stopped_path)})


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--run', type=Path, required=True)
    parser.add_argument('--stopped', type=Path, required=True)
    parser.add_argument('--candidate', required=True)
    parser.add_argument('--lease', required=True)
    parser.add_argument('--mode', choices=('idle', 'retain-both', 'revoke-one'), required=True)
    args = parser.parse_args(argv)
    print(json.dumps(verify(args.run, args.stopped, args.candidate, args.lease, args.mode), sort_keys=True))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
