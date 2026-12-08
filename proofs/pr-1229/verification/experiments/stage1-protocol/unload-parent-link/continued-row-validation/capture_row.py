"""Extract the real recovered work, complete row validation and Full binding from one Rust archive."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

from clone_profile import check_clone_mappings, extend_question
from receipt_profile import (check_activation_mappings, check_process_mappings, check_receipt_mappings,
                             extend_activation, extend_process, extend_receipt)
from row_input import CONSTRUCTOR, FULL, HERE, PARENT, PRODUCTION_INPUTS, REQUEST_ACCESSOR, ROOT, VALIDATOR, WRONG, variant_source

sys.path.insert(0, str(HERE.parent / 'continued-action-match'))
import capture_action as action

work = action.work
LIB = 'SandproofJointRow'
VALIDATE = work.WORK + '::full::validate::validate_record'
BINDING = work.WORK + '::full::validate::full_binding'
READY = work.WORK + '::full::continuation::ready_records'
VARIANTS = ('original', WRONG)


def profile(*, ready=False, rows=False, receipt=False, process=False, activation=False, question=False):
    if rows and not ready:
        raise ValueError('row recognition requires the ready_records caller')
    prior = work.profile()
    opts = prior['charon_options']
    opts['include'] += [
        VALIDATE, BINDING, work.WORK + '::*::request', work.WORK + '::full::end::CaptureEndRecord',
        work.CORE + '::capture::RestoreEligibility', work.CORE + '::model::Command', work.CORE + '::model::EffectId',
        'sandproof_protocol::WorkAction', 'sandproof_protocol::lifecycle::authority::AcceptedLifecycleIntent',
        'sandproof_protocol::lifecycle::request::LifecycleRequest', 'sandproof_protocol::lifecycle::request::LifecycleOperation',
        'sandproof_protocol::lifecycle::manifest::CaptureBinding', work.CRATE + '::capture::source::SourceObservationRequirement',
        work.CRATE + '::capture::work::FullCaptureWorkRequest', work.CRATE + '::capture::work::PauseWorkRequest',
    ]
    roots = [work.ROOT_FN, VALIDATE, BINDING]
    if ready:
        roots.insert(0, READY)
        opts['start_from'] = [READY]
        opts['include'] += [READY, work.WORK + '::codec::Sources', work.CRATE + '::host_contract::HostEvidence']
    if rows:
        registered = HERE.parents[1] / 'unload-continued-observation/capture-profile.json'
        opts['include'] = list(dict.fromkeys(opts['include'] + json.loads(registered.read_bytes())['charon_options']['include']))
    if receipt:
        if not rows:
            raise ValueError('receipt validation requires the complete continued-row caller')
        extend_receipt(opts)
    if process:
        if not receipt:
            raise ValueError('process recognition requires the validated receipt')
        extend_process(opts)
    if activation:
        if not process:
            raise ValueError('activation matching requires the process caller')
        extend_activation(opts)
    if question:
        if not activation:
            raise ValueError("question cloning requires the historical command caller")
        extend_question(opts)
    return dict(roots=roots, charon_options=opts,
                aeneas_options=[LIB if x == work.LIB else x for x in prior['aeneas_options']])


def checked_sources(folder, record, view, variant):
    with (folder / 'source.tar').open('rb') as stream:
        head = subprocess.check_output(['git', 'get-tar-commit-id'], stdin=stream, text=True).strip()
    if head != record['source'] or work.selection.digest(folder / 'source.tar') != record['archive']:
        raise ValueError('different archived joint validation revision')
    seen = set()
    embedded = set()
    with tarfile.open(folder / 'source.tar') as archive:
        for f in filter(None, view['files']):
            name = f['name'].get('Local')
            if not name or Path(name).is_absolute():
                continue
            path = Path(name)
            if path in seen or '..' in path.parts:
                raise ValueError('ambiguous joint validation input')
            seen.add(path)
            current = (ROOT / path).read_bytes()
            expected = variant_source(current, variant) if path == VALIDATOR else current
            if current != archive.extractfile(name).read() or expected != (folder / 'source' / path).read_bytes():
                raise ValueError('different archived or compiled joint validation source: ' + name)
            if f['contents'] is not None:
                embedded.add(path)
                if expected != f['contents'].encode():
                    raise ValueError('different embedded joint validation source: ' + name)
    expected = variant_source((ROOT / VALIDATOR).read_bytes(), variant)
    if not set(PRODUCTION_INPUTS) <= embedded or record['rust_sha256'] != hashlib.sha256(expected).hexdigest():
        raise ValueError('missing the compiled parent, validator or key')


def verify(folder, record, variant, tools, *, ready=False, rows=False, receipt=False, process=False, activation=False, question=False):
    cfg = profile(ready=ready, rows=rows, receipt=receipt, process=process, activation=activation, question=question)
    if variant not in VARIANTS or record['variant'] != variant or record['profile'] != cfg:
        raise ValueError('different joint validation compiler profile')
    target, runs = action.commands(folder, tools, cfg)
    expected = []
    for label, argv in runs:
        log = folder / (label + '.log')
        expected.append(dict(argv=list(map(str, argv)), cwd=str(folder / 'source'), exit_code=0,
                             log=str(log), log_sha256=work.selection.digest(log)))
    ir = folder / 'actual.llbc'
    if record['commands'] != expected or record['ir'] != work.selection.digest(ir):
        raise ValueError('different joint validation commands, logs or LLBC')
    data = json.loads(ir.read_bytes())
    view = data['translated']
    opts = view['options']
    if (data['has_errors'] or any(opts[k] != v for k, v in cfg['charon_options'].items())
            or any(opts[k] for k in ('exclude', 'start_from_if_exists', 'no_typecheck', 'skip_borrowck', 'ullbc'))
            or [v['key'] for v in view['target_information']] != [target]):
        raise ValueError('different joint validation LLBC options')
    checked_sources(folder, record, view, variant)
    gen = folder / 'generated'
    files = {LIB + '/' + f for f in ('Funs.lean', 'Types.lean', 'FunsExternal_Template.lean', 'TypesExternal_Template.lean')}
    if record['generated'] != work.selection.generated_files(gen) or set(record['generated']) != files | {'translation.json'}:
        raise ValueError('different joint validation generated file set')
    inventory = HERE.parent / 'continued-outbox-gate' if ready else HERE
    if rows:
        inventory = HERE.parent / 'continued-returned-row'
    filename = 'receipt-generated-inputs.json' if receipt else 'generated-inputs.json'
    if process:
        filename = 'process-generated-inputs.json'
    if activation:
        filename = 'activation-generated-inputs.json'
    if question:
        filename = 'question-generated-inputs.json'
    if record['generated'] != json.loads((inventory / filename).read_bytes())[variant]:
        raise ValueError('joint validation generation differs from the reviewed functions, types or translation map')
    translation = json.loads((gen / 'translation.json').read_bytes())
    mappings = translation['functions']
    if ready:
        work.selection.check_function_mapping(view['fun_decls'], mappings, READY, LIB, str(PARENT), has_loop=True)
    if rows:
        for name, loop in (('continued_row', False), ('scan_continued_rows', True)):
            work.selection.check_function_mapping(view['fun_decls'], mappings, READY.rsplit('::', 1)[0] + '::' + name,
                                                  LIB, str(PARENT), has_loop=loop)
    for symbol, path in ((work.ROOT_FN, PARENT), (VALIDATE, VALIDATOR), (BINDING, VALIDATOR), (work.WORK + '::full::key', FULL)):
        work.selection.check_function_mapping(view['fun_decls'], mappings, symbol, LIB, str(path))
    for symbol, short, path in (
            (work.WORK + '::{' + work.WORK + '::SourceWork}::request',
             'controller.lifecycle_inbox.source_work.SourceWork.request', REQUEST_ACCESSOR),
            (work.CRATE + '::capture::continuation::{' + work.CRATE + '::capture::continuation::OriginalContinueWorkRequest}::from_ended_source',
             'capture.continuation.OriginalContinueWorkRequest.from_ended_source', CONSTRUCTOR)):
        entry, = (m for m in mappings if m['rust_name'] == symbol)
        item, = (f for f in view['fun_decls'] if f and f['def_id'] == entry['def_id'])
        span = item['item_meta']['span']['Untagged']['data']
        if (entry['lean_name'] != LIB + '.' + short or entry['lean_file'] != LIB + '/Funs.lean'
                or not entry['is_local'] or entry['is_opaque'] or item['item_meta']['opacity'] != 'Transparent'
                or 'Structured' not in item['body'] or view['files'][span['file_id']]['name'].get('Local') != str(path)
                or entry['source'] != dict(file=str(path), begin_line=span['beg']['line'], end_line=span['end']['line'])):
            raise ValueError('different request accessor or constructor: ' + symbol)
    if receipt:
        check_receipt_mappings(view, mappings, LIB)
    if process:
        check_process_mappings(view, mappings, LIB)
    if activation:
        check_activation_mappings(view, mappings, LIB)
    if question:
        check_clone_mappings(view, mappings, translation['types'], LIB)
    return view, mappings


def read(folder, variant, tools, *, ready=False, rows=False, receipt=False, process=False, activation=False, question=False):
    path = folder / 'result.json'
    before = path.read_bytes()
    record = json.loads(before)
    if record.get('complete') is not True:
        raise ValueError('incomplete joint validation capture')
    view, mappings = verify(folder, record, variant, tools, ready=ready, rows=rows, receipt=receipt, process=process, activation=activation, question=question)
    if before != path.read_bytes():
        raise ValueError('joint validation receipt changed during readback')
    return record, view, mappings


def capture(folder, variant, tools, *, ready=False, rows=False, receipt=False, process=False, activation=False, question=False):
    cfg = profile(ready=ready, rows=rows, receipt=receipt, process=process, activation=activation, question=question)
    folder.mkdir(mode=0o700)
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    result = dict(complete=False, commands=[], source=head, variant=variant, profile=cfg)
    try:
        archive, src = folder / 'source.tar', folder / 'source'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, head], cwd=ROOT, check=True)
        src.mkdir()
        with tarfile.open(archive) as bundle:
            bundle.extractall(src, filter='data')
        selected = src / VALIDATOR
        selected.write_bytes(variant_source(selected.read_bytes(), variant))
        result.update(archive=work.selection.digest(archive), rust_sha256=work.selection.digest(selected))
        env = dict(os.environ, CARGO_INCREMENTAL='0', CARGO_NET_OFFLINE='true', CARGO_TARGET_DIR=str(folder / 'target'))
        for flag in ('CARGO_ENCODED_RUSTFLAGS', 'RUSTFLAGS'):
            env.pop(flag, None)
        (folder / 'generated').mkdir()
        for label, argv in action.commands(folder, tools, cfg)[1]:
            work.selection.command(result, env, src, folder, label, argv)
        result.update(ir=work.selection.digest(folder / 'actual.llbc'),
                      generated=work.selection.generated_files(folder / 'generated'))
        verify(folder, result, variant, tools, ready=ready, rows=rows, receipt=receipt, process=process, activation=activation, question=question)
        result['complete'] = True
    finally:
        (folder / 'result.json').write_text(json.dumps(result, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--variant', choices=VARIANTS, required=True)
    parser.add_argument('--tools', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    capture(args.output.resolve(), args.variant, args.tools.resolve(strict=True))
