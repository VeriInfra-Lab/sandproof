"""Extract the actual full::matches_action and its closure for each selected Rust variant."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

from action_input import HERE, SOURCE, WRONG, action_source
sys.path.insert(0, str(HERE.parent / 'continued-work-question'))
import capture_work as work

LIB = 'SandproofSourceActionMatch'
MATCH = work.WORK + '::full::matches_action'
KEY = work.WORK + '::full::key'
VARIANTS = ('original', WRONG)


def profile():
    cfg = work.profile()
    opts = cfg['charon_options']
    opts['start_from'] = [MATCH]
    opts['include'] = [
        MATCH, KEY, work.WORK + '::SourceWorkRecord', work.WORK + '::SourceWork',
        work.WORK + '::SourceAnchor', work.WORK + '::full::CaptureWork',
        work.CRATE + '::controller::internal_inbox::model::InternalLocalBinding', 'sandproof_protocol::WorkAction',
        *[work.CORE + '::model::' + name for name in ('World', 'Command', 'OperationKey', 'LogicalEffectId',
          'LogicalEffectRecord', 'EffectId', 'EffectOrigin', 'SnapshotManifestRef', '*::logical_effect',
          '*::command', '*::sandbox')], work.CORE + '::store::Store',
    ]
    return dict(roots=['matches_action'], charon_options=opts,
                aeneas_options=[LIB if arg == work.LIB else arg for arg in cfg['aeneas_options']])


def commands(folder, tools, cfg):
    target, charon, aeneas = work.selection.fixed_tools(tools)
    ir = folder / 'actual.llbc'
    opts = cfg['charon_options']
    flags = [arg for name, flag in [('start_from', '--start-from'), ('include', '--include'), ('opaque', '--opaque')]
             for pattern in opts[name] for arg in (flag, pattern)]
    return target, [
        ('charon', [charon, 'cargo', '--preset=aeneas', '--error-on-warnings', '--sysroot', 'default', *flags,
                    '--dest-file', ir, '--', '--manifest-path', 'controller-service/Cargo.toml', '--lib',
                    '--locked', '--offline', '--target', target]),
        ('aeneas', [aeneas, *cfg['aeneas_options'], '-dest', folder / 'generated', ir]),
    ]


def verify(folder, record, variant, tools):
    cfg = profile()
    if record['variant'] != variant or record['profile'] != cfg or variant not in VARIANTS:
        raise ValueError('different matches_action capture profile or variant')
    src = folder / 'source'
    archive = folder / 'source.tar'
    target, runs = commands(folder, tools, cfg)
    expected = []
    for label, argv in runs:
        log = folder / (label + '.log')
        expected.append(dict(argv=list(map(str, argv)), cwd=str(src), exit_code=0, log=str(log),
                             log_sha256=work.selection.digest(log)))
    if record['commands'] != expected or work.selection.digest(archive) != record['archive']:
        raise ValueError('different actual action compiler commands, logs or archive')
    with archive.open('rb') as stream:
        commit = subprocess.check_output(['git', 'get-tar-commit-id'], stdin=stream, text=True).strip()
    if commit != record['source']:
        raise ValueError('different archived matches_action revision')
    module = action_source((work.ROOT / SOURCE).read_bytes(), variant)
    ir = (folder / 'actual.llbc').read_bytes()
    if hashlib.sha256(ir).hexdigest() != record['ir'] or hashlib.sha256(module).hexdigest() != record['rust_sha256']:
        raise ValueError('different selected action Rust or compiled IR')
    data = json.loads(ir)
    view = data['translated']
    opts = view['options']
    if (data['has_errors'] or any(opts[k] != v for k, v in cfg['charon_options'].items())
            or any(opts[k] for k in ('exclude', 'start_from_if_exists', 'no_typecheck', 'skip_borrowck', 'ullbc'))
            or [t['key'] for t in view['target_information']] != [target]):
        raise ValueError('different action LLBC inputs')
    seen = set()
    with tarfile.open(archive) as bundle:
        for entry in view['files']:
            if not entry:
                continue
            path = Path(entry['name']['Local'])
            if path.is_absolute():
                continue
            current = (work.ROOT / path).read_bytes()
            actual = module if path == SOURCE else current
            if (path in seen or bundle.extractfile(str(path)).read() != current or (src / path).read_bytes() != actual
                    or (entry['contents'] is not None and entry['contents'].encode() != actual)
                    or (path == SOURCE and entry['contents'] is None)):
                raise ValueError('changed action source in current, archived, staged or extracted inputs: ' + str(path))
            seen.add(path)
    if SOURCE not in seen:
        raise ValueError('missing the actual selected action source')
    generated = folder / 'generated'
    inventory = {LIB + '/' + name for name in ('Types.lean', 'Funs.lean', 'TypesExternal_Template.lean',
                                                  'FunsExternal_Template.lean')} | {'translation.json'}
    if set(record['generated']) != inventory or record['generated'] != work.selection.generated_files(generated):
        raise ValueError('the recorded action outputs have changed')
    funcs = json.loads((generated / 'translation.json').read_bytes())['functions']
    for symbol in (MATCH, KEY):
        work.selection.check_function_mapping(view['fun_decls'], funcs, symbol, LIB, str(SOURCE))
    for typ, method in (('World', 'logical_effect'), ('EffectId', 'command'), ('Command', 'sandbox')):
        symbol = work.CORE + '::model::{' + work.CORE + '::model::' + typ + '}::' + method
        entry, = [f for f in funcs if f['rust_name'] == symbol]
        item, = [f for f in view['fun_decls'] if f and f['def_id'] == entry['def_id']]
        span = item['item_meta']['span']['Untagged']['data']
        model = 'controller-core/src/model.rs'
        if (entry['lean_name'] != LIB + '.sandbox_controller_core.model.' + typ + '.' + method
                or entry['lean_file'] != LIB + '/Funs.lean' or entry['is_local'] or entry['is_opaque']
                or entry['source']['file'] != model or item['item_meta']['opacity'] != 'Transparent'
                or 'Structured' not in item['body'] or view['files'][span['file_id']]['name'].get('Local') != model
                or (span['beg']['line'], span['end']['line']) != (entry['source']['begin_line'], entry['source']['end_line'])):
            raise ValueError('different generated action accessor: ' + symbol)
    closure, = [f for f in funcs if f['rust_name'].startswith(MATCH + '::') and '::{closure' in f['rust_name']
                and f['lean_name'].endswith('call_once')]
    decl, = [f for f in view['fun_decls'] if f and f['def_id'] == closure['def_id']]
    span = decl['item_meta']['span']['Untagged']['data']
    if (closure['is_opaque'] or not closure['is_local'] or closure['source']['file'] != str(SOURCE)
            or decl['item_meta']['opacity'] != 'Transparent' or 'Structured' not in decl['body']
            or view['files'][span['file_id']]['name'].get('Local') != str(SOURCE)
            or (span['beg']['line'], span['end']['line']) != (closure['source']['begin_line'], closure['source']['end_line'])):
        raise ValueError('missing the actual mapped action closure body')
    return closure


def read(folder, variant, tools):
    path = folder / 'result.json'
    before = path.read_bytes()
    record = json.loads(before)
    if record.get('complete') is not True:
        raise ValueError('expected the complete actual match capture')
    closure = verify(folder, record, variant, tools)
    if before != path.read_bytes():
        raise ValueError('matches_action capture receipt changed during readback')
    return record, closure


def capture(out, variant, tools):
    cfg = profile()
    revision = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=work.ROOT, text=True).strip()
    out.mkdir(mode=0o700)
    result = dict(complete=False, variant=variant, source=revision, profile=cfg, commands=[])
    try:
        src, archive = out / 'source', out / 'source.tar'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, revision], cwd=work.ROOT, check=True)
        src.mkdir()
        with tarfile.open(archive) as bundle:
            bundle.extractall(src, filter='data')
        module = src / SOURCE
        module.write_bytes(action_source(module.read_bytes(), variant))
        result.update(archive=work.selection.digest(archive), rust_sha256=work.selection.digest(module))
        env = dict(os.environ, CARGO_INCREMENTAL='0', CARGO_NET_OFFLINE='true', CARGO_TARGET_DIR=str(out / 'target'))
        for key in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS'):
            env.pop(key, None)
        (out / 'generated').mkdir()
        _, compiled = commands(out, tools, cfg)
        for label, argv in compiled:
            work.selection.command(result, env, src, out, label, argv)
        result.update(ir=work.selection.digest(out / 'actual.llbc'),
                      generated=work.selection.generated_files(out / 'generated'))
        verify(out, result, variant, tools)
        result['complete'] = True
    finally:
        (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--variant', choices=VARIANTS, required=True)
    for name in ('output', 'tools'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    capture(args.output.resolve(), args.variant, args.tools.resolve(strict=True))
