"""Independently verify a private Gate A export against the original intent and copied SQLite authority."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _gate_a_saved_b import match_saved_b, require, verify_files, verify_material_version
from lifecycle_unload_runtime import original_json
from tools.system_acceptance import private_path


def verify_sql(database, adoption):
    database = private_path(database)
    before = database.stat()
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro', uri=True, timeout=3)) as conn:
        conn.execute('PRAGMA query_only = ON')
        row = conn.execute('SELECT operation,plan,digest,reserved_bytes,seal,phase '
                           'FROM host_checkpoint_material WHERE checkpoint=?',
                           (adoption['checkpoint'],)).fetchone()
        require(row is not None, 'exported host SQLite lacks the original adoption')
        key, plan, digest, reserved, seal, phase = row
    after = database.stat()
    require((before.st_dev, before.st_ino, before.st_size, before.st_mtime_ns, before.st_ctime_ns)
            == (after.st_dev, after.st_ino, after.st_size, after.st_mtime_ns, after.st_ctime_ns),
            'exported SQLite identity changed during readback')
    end = 2 + int.from_bytes(seal[:2], 'big')
    require(phase == 2 and json.loads(key) == adoption['operation'] and plan == adoption['manifest_utf8'].encode()
            and digest.hex() == adoption['manifest_sha256'] and reserved == adoption['adopted_bytes']
            and len(seal) == 8192 and 2 < end <= len(seal) and not any(seal[end:])
            and json.loads(seal[2:end]) == adoption['seal'],
            'exported SQLite key, manifest, quota or original seal differs')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('bundle', 'intent', 'database', 'material'):
        parser.add_argument('--' + name, type=Path, required=True)
    for name in ('bundle-sha256', 'intent-sha256', 'node-id'):
        parser.add_argument('--' + name, required=True)
    parser.add_argument('--node-generation', required=True, type=int)
    args = parser.parse_args(argv)
    bundle = original_json(args.bundle, 2 * 1024**2, expected_sha256=args.bundle_sha256)
    intent = original_json(args.intent, 65536, expected_sha256=args.intent_sha256)
    key, request = intent['operation'], intent['request']
    require(bundle['save']['request'] == request and args.node_generation > 0,
            'exported request or independently registered host differs')
    node = dict(deployment_id=key['deployment'], node_id=args.node_id, node_generation=args.node_generation)
    checkpoint = match_saved_b(bundle, key, request['action']['expected']['execution'], node)
    verify_sql(args.database, bundle['adoption'])
    if checkpoint['scope']=='training-whole-root-v1':
        database = private_path(args.database)
        with closing(sqlite3.connect(database.as_uri()+'?mode=ro&immutable=1',uri=True,timeout=3)) as conn:
            version = verify_material_version(conn,bundle['adoption']['plan'],bundle['whole_root_material'])
        require(version==bundle['whole_root_version'], 'archive contains a different original whole-root version')
    verify_files(bundle, args.material, original=False)
    print(json.dumps(dict(operation=key, checkpoint=checkpoint['checkpoint'], candidate=bundle['candidate'],
                          manifest_sha256=bundle['adoption']['manifest_sha256'],
                          material_files=len(bundle['adoption']['plan']['files']),
                          direct_redis_record='record' in bundle['redis']), sort_keys=True))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
