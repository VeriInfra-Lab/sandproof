"""Correlate one measured training Save with a lost original Host mTLS reply.

Consume private, independently pinned records. Never start services or fault a
connection. This verifier cannot certify that uninstrumented reads were absent.
"""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
from contextlib import closing
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import subprocess
import sys


def require(ok, detail):
    if not ok:
        raise ValueError(detail)


def sha_pin(value):
    return isinstance(value, str) and re.fullmatch(r'[0-9a-f]{64}', value) is not None


def natural(value, *, positive=False):
    return type(value) is int and value >= int(positive)


def timestamp(row, field):
    value = row[field]
    require(natural(value, positive=True), f'original monotonic timestamp required: {field}')
    return value


def digest_bytes(value):
    require(type(value) is list and len(value) == 32
            and all(type(i) is int and 0 <= i < 256 for i in value) and any(value),
            'original nonzero 32-byte digest required')
    return bytes(value).hex()


def validate_transport(evidence, bundle, intent):
    from _save_receipt_barrier import whole_root_save_material

    key = intent['operation']
    adoption = bundle['adoption']
    save_result = bundle['save']['result']
    attempts = evidence['attempts']
    require(2 <= len(attempts) <= 16, 'one Execute and finite same-key observations required')
    original_dispatch = attempts[0]['call']['dispatch']
    require(evidence['operation'] == key and original_dispatch['intent'] == intent,
            'original mTLS call does not bind the published Save')
    source = intent['request']['action']['expected']['execution']
    parent = original_dispatch['parent']
    require(parent['node'] == intent['node'] and parent['session'] == source['session']
            and parent['incarnation'] == source['incarnation']
            and parent['accepted_version'] == intent['lifecycle_version']
            and parent['operation'] != key and parent['operation']['owner'] == key['owner'],
            'original dispatch parent or execution differs')
    material = whole_root_save_material(bundle['whole_root_material'])
    require(material == adoption['plan']['whole_root_material'],
            'original whole-root material differs from the adopted manifest')
    receipted = dict(intent=intent, manifest=list(bytes.fromhex(adoption['manifest_sha256'])),
                     whole_root_material=material,
                     adoption=bundle['redis']['record']['progress']['disposition']['adoption'],
                     reserved_bytes=adoption['adopted_bytes'], physical_parents=adoption['plan']['physical_parents'])
    last_id = 0
    discarded = []
    delivered = []
    for index, row in enumerate(attempts):
        call = row['call']
        require(natural(row['id'], positive=True) and row['id'] > last_id
                and row['path'] == '/internal/checkpoint-save'
                and call == dict(dispatch=original_dispatch, observe=index != 0)
                and all(natural(row[n]) for n in ('forwarded_header_bytes', 'forwarded_body_bytes')),
                'different operation, role, or relay byte census')
        last_id = row['id']
        disposition = row['disposition']
        if row['reply'] is None:
            require(not delivered
                    and (disposition, row['backend_status']) in
                    {('pending', 200), ('unavailable', 503), ('unavailable', None)},
                    'unexpected non-adoption attempt at the receipt boundary')
            continue
        raw_reply = row['raw_reply_utf8'].encode('utf-8')
        require(row['backend_status'] == 200 and 0 < len(raw_reply) <= 8192
                and hashlib.sha256(raw_reply).hexdigest() == row['raw_reply_sha256']
                and json.loads(raw_reply) == row['reply'] == receipted,
                'different original Host adoption reply')
        require(timestamp(row, 'received_ns') <= timestamp(row, 'resolved_ns'),
                'the Host reply must be received before its disposition')
        if disposition == 'peer_gone':
            require(row['forwarded_header_bytes'] == row['forwarded_body_bytes'] == 0,
                    'a naturally closed peer cannot be certified as deliberate loss')
            continue
        if disposition == 'discarded':
            require(not delivered and row['forwarded_header_bytes'] == row['forwarded_body_bytes'] == 0,
                    'lost response forwarded bytes or followed publication')
            discarded.append(row)
        else:
            require(index > 0 and disposition == 'delivered'
                    and row['forwarded_header_bytes'] > 0 and row['forwarded_body_bytes'] > 0,
                    'only an Observe may deliver the original adoption')
            delivered.append(row)
    require(discarded and len(delivered) == 1 and delivered[0] is attempts[-1],
            'first complete success must be discarded and one same-key Observe may deliver')
    held = evidence['held']
    [fault] = [row for row in discarded if row['id'] == held['attempt_id']
               and row.get('peer_open_at_discard') is True]
    require(held['redis_record']['plan'] == bundle['redis']['record']['plan']
            and held['redis_record']['progress']['state'] == 'claimed'
            and held['phase'] == 2 and held['manifest_sha256'] == adoption['manifest_sha256']
            and held['public_ready'] is False,
            'independent held readback lacks phase 2 or precedes the claimed original operation')
    require(timestamp(fault, 'received_ns') <= timestamp(held, 'observed_ns')
            <= min(timestamp(row, 'resolved_ns') for row in discarded)
            <= max(timestamp(row, 'resolved_ns') for row in discarded)
            < timestamp(delivered[0], 'resolved_ns') <= timestamp(evidence['public'], 'observed_ns'),
            'held, discarded, recovered and published events lack causal ordering')
    public = evidence['public']
    db_identity = held['database_identity']
    require(db_identity == public['database_identity'] and set(db_identity) == {'device','inode'}
            and natural(db_identity['device']) and natural(db_identity['inode'], positive=True)
            and sha_pin(held['capture_sha256']) and public['capture_sha256'] == held['capture_sha256']
            and public['adopted_directory'] == held['adopted_directory'] == adoption['seal']['directory'],
            'held and final snapshots must identify the same original host database')
    require(public['view'] == save_result and public['same_request'] == intent['request']
            and public['same_acceptance'] == bundle['save']['acceptance']
            and public['same_view'] == save_result and public['different_request_status'] == 409,
            'original public key did not replay or refuse a changed request')
    return held, digest_bytes(receipted['adoption']), fault['call']['observe']


COUNT_FIELDS = (
    'guest_capture_seal_read_bytes', 'guest_export_hash_read_bytes', 'guest_export_stream_read_bytes',
    'host_initial_stream_read_bytes', 'host_observe_stream_read_bytes',
    'host_initial_material_file_read_bytes', 'host_observe_material_file_read_bytes',
    'host_initial_stream_opens', 'host_observe_stream_opens',
)



def verify_raw_counts(path, measured):
    """Recalculate the reported aggregates from listener-scoped raw counters."""
    files = measured['files']
    totals = [dict.fromkeys(COUNT_FIELDS, 0) for _ in files]
    source_hash = hashlib.sha256()
    seen = 0
    with path.open('rb') as stream:
        for raw in stream:
            seen += len(raw)
            require(seen <= 64*1024**2 and len(raw) <= 4096,
                    'raw counter ledger exceeds the finite original budget')
            source_hash.update(raw)
            row = json.loads(raw)
            i, kind = row['ordinal'], row['kind']
            require(row['operation'] == measured['operation'] and natural(i) and i < len(files)
                    and kind in COUNT_FIELDS and natural(row['value'], positive=True)
                    and natural(row['fd']) and natural(row['pid'], positive=True)
                    and natural(row['start_ticks'], positive=True)
                    and (not kind.endswith('_opens') or row['value'] == 1),
                    'unbound material ordinal, fd, process or count')
            expected = files[i]['guest_file'] if kind.startswith('guest_') else (
                files[i]['host_file'] if '_material_file_' in kind else None)
            require(expected is None or row['file'] == expected,
                    'raw count does not name the original material inode')
            totals[i][kind] += row['value']
    require(seen > 0 and source_hash.hexdigest() == measured['raw_counters_sha256']
            and all(total == {field: item[field] for field in COUNT_FIELDS}
                    for item, total in zip(files, totals, strict=True)),
            'original counter bytes or recomputed material totals differ')


def verify_counts(measured, adoption, key):
    coverage = measured['coverage']
    require(measured['operation'] == key and measured['manifest_sha256'] == adoption['manifest_sha256']
            and coverage == dict(before_capture=True, through_same_key_observe=True,
                                 before_independent_material_read=True, lost_events=0)
            and sha_pin(measured['raw_counters_sha256']),
            'missing original read-counter coverage or trace identity')
    files = adoption['plan']['files']
    rows = measured['files']
    require(len(rows) == len(files) == len(adoption['seal']['files']), 'original material ordinals missing')
    host_copy_ok = True
    guest_export_one_read = True
    for ordinal, (row, file, seal) in enumerate(zip(rows, files, adoption['seal']['files'], strict=True)):
        require(row['ordinal'] == ordinal and row['bytes'] == seal['len'] == file['bytes']
                and row['sha256'] == digest_bytes(file['sha256'])
                and row['host_file'] == dict(device=seal['device'], inode=seal['inode'])
                and set(row['guest_file']) == {'device','inode'}
                and natural(row['guest_file']['device']) and natural(row['guest_file']['inode'], positive=True)
                and all(natural(row[field]) for field in COUNT_FIELDS),
                'counter omitted an ordinal, changed a material inode, or returned an invalid count')
        size = file['bytes']
        host_copy_ok &= (
            row['host_initial_stream_opens'] == 1 and row['host_initial_stream_read_bytes'] == size
            and row['host_initial_material_file_read_bytes'] == 0
            and row['host_observe_stream_opens'] == 0 and row['host_observe_stream_read_bytes'] == 0
            and row['host_observe_material_file_read_bytes'] == 0
        )
        guest_export_one_read &= (row['guest_export_stream_read_bytes'] == size
                                  and row['guest_export_hash_read_bytes'] == 0)
    return dict(host_one_copy_no_observe_consumption=host_copy_ok,
                guest_export_one_read=guest_export_one_read,
                totals={field: sum(row[field] for row in rows) for field in COUNT_FIELDS})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('checkout', 'bundle', 'held-database', 'final-database', 'transport'):
        parser.add_argument(f'--{name}', required=True, type=Path)
    parser.add_argument('--counters', type=Path)
    parser.add_argument('--raw-counters', type=Path)
    parser.add_argument('--counters-sha256')
    for name in ('candidate', 'bundle-sha256', 'held-database-sha256', 'final-database-sha256',
                 'transport-sha256', 'node-id',
                 'host-leaf-sha256', 'center-leaf-sha256'):
        parser.add_argument(f'--{name}', required=True)
    parser.add_argument('--node-generation', required=True, type=int)
    args = parser.parse_args()
    checkout = args.checkout.resolve(strict=True)
    commit = subprocess.check_output(['git', '-C', str(checkout), 'rev-parse', 'HEAD'],
                                     text=True, timeout=10).strip()
    require(commit == args.candidate, 'different audit checkout')
    sys.path[:0] = [str(checkout/'tests/system'), str(checkout)]
    from _gate_a_saved_b import match_saved_b, verify_material_version
    from lifecycle_unload_runtime import original_json
    from tools.system_acceptance import digest, private_path
    from training_checkpoint_saved_b_verify import verify_sql

    bundle = original_json(args.bundle, 2*1024**2, expected_sha256=args.bundle_sha256)
    transport = original_json(args.transport, 1024**2, expected_sha256=args.transport_sha256)
    count_inputs = (args.counters,args.raw_counters,args.counters_sha256)
    require(all(count_inputs) or not any(count_inputs), 'provide one complete set of actual material counters')
    require(transport['source_bundle_sha256'] == args.bundle_sha256
            and transport['fault'] == 'host-mtls-reply-loss' and transport['role_restarted'] is False
            and transport['mount']['fstype'] == 'xfs' and transport['mount']['uuid'],
            'different original Save bundle, mount or fault')
    require(sha_pin(args.host_leaf_sha256) and sha_pin(args.center_leaf_sha256)
            and (transport['host_leaf_sha256'], transport['center_leaf_sha256']) ==
                (args.host_leaf_sha256, args.center_leaf_sha256), 'different protected mTLS peers')
    adoption = bundle['adoption']
    intent = json.loads(bytes(adoption['plan']['accepted_request']))
    key = intent['operation']
    node = dict(deployment_id=key['deployment'], node_id=args.node_id, node_generation=args.node_generation)
    require(bundle['candidate'] == commit and args.node_generation > 0, 'different original Save candidate or node')
    checkpoint = match_saved_b(bundle, key, intent['request']['action']['expected']['execution'], node)
    require(checkpoint['scope'] == 'training-whole-root-v1', 'original whole-root trial required')
    held, receipt, lost_observe = validate_transport(transport, bundle, intent)
    for path, pin in ((args.held_database, args.held_database_sha256), (args.final_database, args.final_database_sha256)):
        require(sha_pin(pin) and digest(private_path(path)) == pin, 'different protected SQLite snapshot')
        verify_sql(path, adoption)
        with closing(sqlite3.connect(path.as_uri()+'?mode=ro', uri=True, timeout=3)) as db:
            db.execute('PRAGMA query_only=ON')
            require(verify_material_version(db, adoption['plan'], bundle['whole_root_material'])
                    == bundle['whole_root_version'], 'original SQLite material version differs')
            [(capture_operation, capture_intent)] = db.execute(
                'SELECT operation,intent FROM host_checkpoint_capture LIMIT 2').fetchall()
        require(json.loads(capture_operation) == key
                and hashlib.sha256(capture_intent).hexdigest() == held['capture_sha256'],
                'independent copy does not contain the same original capture row')
    require(transport['public']['database_sha256'] == args.final_database_sha256
            and held['database_sha256'] == args.held_database_sha256,
            'held transport evidence does not bind its independently read SQLite snapshot')
    measured = dict(material_reads_measured=False)
    if all(count_inputs):
        counts = original_json(args.counters, 1024**2, expected_sha256=args.counters_sha256)
        measured.update(material_reads_measured=True, **verify_counts(counts, adoption, key))
        verify_raw_counts(private_path(args.raw_counters), counts)
    print(json.dumps(dict(candidate=commit, key=key, checkpoint=checkpoint['checkpoint'],
                          manifest_sha256=adoption['manifest_sha256'], adoption_sha256=receipt,
                          durable_phase_2=True, lost_original_host_reply=True, role_restarted=False,
                          faulted_call='observe' if lost_observe else 'execute', original_observe_recovered=True,
                          original_public_replay=True, **measured), sort_keys=True))
    return 0 if measured.get('host_one_copy_no_observe_consumption', True) else 1


if __name__ == '__main__':
    raise SystemExit(main())
