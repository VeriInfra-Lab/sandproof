"""Extract the complete decoded row validator on the current source revision."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-row-validation'))
import capture_row as row

LIB = 'SandproofValidatedRow'
ROOT = row.ROOT
SOURCE = row.VALIDATOR
KEY = row.work.WORK + '::full::key'


def profile():
    prior = row.profile()
    options = prior['charon_options']
    options['start_from'] = [row.VALIDATE]
    options['include'] = [x for x in options['include'] if x not in (
        row.BINDING, row.work.WORK + '::*::request', row.work.ROOT_FN)]
    return dict(roots=[row.VALIDATE], charon_options=options,
                aeneas_options=[LIB if x == row.LIB else x for x in prior['aeneas_options']])


def read(out, tools):
    receipt = (out / 'result.json').read_bytes()
    result = json.loads(receipt)
    cfg = profile()
    target, commands = row.action.commands(out, tools, cfg)
    digest = row.work.selection.digest
    if result['complete'] is not True or result['profile'] != cfg or result['ir'] != digest(out / 'actual.llbc'):
        raise ValueError('incomplete or changed validator extraction')
    ir = json.loads((out / 'actual.llbc').read_bytes())
    view = ir['translated']
    if (ir['has_errors'] or any(view['options'][k] != v for k, v in cfg['charon_options'].items())
            or any(view['options'][k] for k in ('exclude', 'start_from_if_exists', 'no_typecheck', 'skip_borrowck', 'ullbc'))
            or [v['key'] for v in view['target_information']] != [target]):
        raise ValueError('different validator compiler options')
    expected = [dict(argv=list(map(str, cmd)), cwd=str(out / 'source'), exit_code=0, log=str(out / (name + '.log')),
                     log_sha256=digest(out / (name + '.log'))) for name, cmd in commands]
    if expected != result['commands'] or result['generated'] != row.work.selection.generated_files(out / 'generated'):
        raise ValueError('validator commands or generated inputs changed')
    with (out / 'source.tar').open('rb') as f:
        head = subprocess.check_output(['git', 'get-tar-commit-id'], stdin=f, text=True).strip()
    if head != result['source'] or digest(out / 'source.tar') != result['archive']:
        raise ValueError('different source archive')
    seen = set()
    with tarfile.open(out / 'source.tar') as ar:
        for f in filter(None, view['files']):
            name = f['name'].get('Local')
            if not name or Path(name).is_absolute():
                continue
            path = Path(name)
            if '..' in path.parts or path in seen:
                raise ValueError('ambiguous validator source')
            seen.add(path)
            data = (ROOT / path).read_bytes()
            if data != ar.extractfile(name).read() or data != (out / 'source' / path).read_bytes():
                raise ValueError('archived and compiled validator inputs differ: ' + name)
            if f['contents'] is not None and f['contents'].encode() != data:
                raise ValueError('different Rust embedded in validator LLBC')
            if path in (SOURCE, row.FULL) and f['contents'] is None:
                raise ValueError('missing embedded Rust for the validator or key')
    if not {SOURCE, row.FULL} <= seen:
        raise ValueError('missing validator or key')
    mappings = json.loads((out / 'generated/translation.json').read_bytes())['functions']
    for symbol, path in ((row.VALIDATE, SOURCE), (KEY, row.FULL)):
        row.work.selection.check_function_mapping(view['fun_decls'], mappings, symbol, LIB, str(path))
    callbacks = [m for m in mappings if m['rust_name'].startswith(row.VALIDATE + '::')
                 and m['lean_name'].endswith('.call_once')]
    if len(callbacks) != 4:
        raise ValueError('expected four callbacks')
    for m in callbacks:
        entry, = (f for f in view['fun_decls'] if f and f['def_id'] == m['def_id'])
        span = entry['item_meta']['span']['Untagged']['data']
        if (m['is_opaque'] or not m['is_local'] or m['lean_file'] != LIB + '/Funs.lean'
                or entry['item_meta']['opacity'] != 'Transparent' or 'Structured' not in entry['body']
                or view['files'][span['file_id']]['name'].get('Local') != str(SOURCE)
                or m['source'] != dict(file=str(SOURCE), begin_line=span['beg']['line'], end_line=span['end']['line'])):
            raise ValueError('different generated validator callback')
    const, = (g['item_meta'] for g in view['global_decls'] if g and g['item_meta']['name']
              == [{'Ident': [part, 0]} for part in (row.work.WORK + '::full::RECORD_BYTES').split('::')])
    span = const['span']['Untagged']['data']
    if (view['files'][span['file_id']]['name'].get('Local') != str(row.FULL)
            or const['source_text'] != 'const RECORD_BYTES: usize = 131_072;'
            or receipt != (out / 'result.json').read_bytes()):
        raise ValueError('different record size or extraction receipt')
    return result


def capture(out, tools):
    out.mkdir(mode=0o700)
    cfg = profile()
    result = dict(complete=False, profile=cfg, commands=[])
    try:
        head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
        archive, source = out / 'source.tar', out / 'source'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, head], cwd=ROOT, check=True)
        source.mkdir()
        with tarfile.open(archive) as f:
            f.extractall(source, filter='data')
        (out / 'generated').mkdir()
        env = dict(os.environ, CARGO_INCREMENTAL='0', CARGO_NET_OFFLINE='true', CARGO_TARGET_DIR=str(out / 'target'))
        for flag in ('CARGO_ENCODED_RUSTFLAGS', 'RUSTFLAGS'):
            env.pop(flag, None)
        for label, cmd in row.action.commands(out, tools, cfg)[1]:
            row.work.selection.command(result, env, source, out, label, cmd)
        result.update(complete=True, source=head, archive=row.work.selection.digest(archive),
                      ir=row.work.selection.digest(out / 'actual.llbc'),
                      generated=row.work.selection.generated_files(out / 'generated'))
        (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
        read(out, tools)
    except BaseException:
        result['complete'] = False
        raise
    finally:
        (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('tools', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    capture(args.output.resolve(), args.tools.resolve(strict=True))
