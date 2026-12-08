"""Reproduce the #773 profile on the fixed caller and its single Rust mutation."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile

from preparation import HERE, ROOT, SOURCE, STAGE, VARIANTS, selected
from projection import check_function_mapping

sys.path.insert(0, str(STAGE))
sys.path.insert(0, str(HERE.parent/'continued-history'))
from unload_audit_driver import command, digest
import sources

LIB = 'SandproofUnloadContinuedReady'
START = b'identity val1 0#usize'
SKIP = b'identity val1 1#usize'
# #773 retained source coordinates from the original proof and the final same-function capture.
POSITION = re.compile(rb"(?m)^(    Source: '[^'\n]+', lines? )\d+:\d+(?:-\d+:\d+)?(?= -/|\n)")
LOOP = b'def controller.lifecycle_inbox.source_work.full.continuation.ready_records_loop\n'
BODY = b'def\n  controller.lifecycle_inbox.source_work.full.continuation.ready_records_loop.body\n'


def profile():
    return sources.frozen(sources.READER/'capture-profile.json', sources.READER_INVENTORY)


def check_ir(ir, rust, target, cfg):
    data = json.loads(ir.read_bytes())
    view, options = data['translated'], cfg['charon_options']
    actual = view['options']
    if (data['has_errors'] or any(actual[k] != v for k, v in options.items())
            or any(actual[k] for k in ('exclude', 'start_from_if_exists', 'skip_borrowck',
                                       'no_typecheck', 'monomorphize', 'remove_unused_clauses'))
            or {v['key'] for v in view['target_information']} != {target}):
        raise ValueError('continued reader profile or target differs')
    file, = [f for f in view['files'] if f and f['name'].get('Local') == str(SOURCE)]
    if file['contents'] is None or file['contents'].encode() != rust:
        raise ValueError('continued reader does not contain the exact compiled Rust')
    for name in cfg['roots']:
        path = [{'Ident': [part, 0]} for part in (options['start_from'][0].rsplit('::', 1)[0]+'::'+name).split('::')]
        decl, = [f for f in view['fun_decls'] if f and f['item_meta']['name'] == path]
        if decl['item_meta']['opacity'] != 'Transparent' or not isinstance(decl['body'], dict) or 'Structured' not in decl['body']:
            raise ValueError('hidden continued reader or row scan')
    for entry in view['files']:
        if not entry or 'Local' not in entry['name'] or entry['contents'] is None:
            continue
        name = Path(entry['name']['Local'])
        if not name.is_absolute() and entry['contents'].encode() != (rust if name == SOURCE else (ROOT/name).read_bytes()):
            raise ValueError('different embedded Rust file: ' + str(name))
    return view['fun_decls']


def generated_files(directory):
    return {str(p.relative_to(directory)): digest(p) for p in directory.rglob('*') if p.is_file()}


def generated_caller(generated, variant, cfg):
    expected = {LIB+'/'+name for name in cfg['original_lean']} | {'translation.json'}
    if set(generated_files(generated)) != expected or variant not in VARIANTS:
        raise ValueError('expected the original complete generated file set')
    for name, checksum in cfg['original_lean'].items():
        original = sources.checked(sources.READER/'extraction'/name, checksum)
        if name == 'Funs.lean':
            if original.count(START) != 1 or SKIP in original:
                raise ValueError('missing unique original entry to the generated loop')
            if variant == 'skip-first':
                original = original.replace(START, SKIP)
        actual = (generated/LIB/name).read_bytes()
        if POSITION.sub(rb'\1#', original) != POSITION.sub(rb'\1#', actual):
            raise ValueError('changed generated declaration in ' + name)
    return (generated/LIB/'Funs.lean').read_bytes()


def install_caller(installed, raw):
    old = (sources.READER/'extraction/Funs.lean').read_bytes()
    for header in (LOOP, BODY):
        def declaration(data):
            if data.count(header) != 1:
                raise ValueError('missing unique generated loop declaration')
            body, end, _ = data.split(header)[1].partition(b'\n/--')
            if not end:
                raise ValueError('incomplete generated loop declaration')
            return body
        if declaration(raw) != declaration(installed):
            raise ValueError('installed loop differs from the actual generated loop')
    sources.check_reader(old, installed)
    before, after = sources.ready_body(old), sources.ready_body(raw)
    if installed.count(before) != 1:
        raise ValueError('expected one complete reader to install')
    return installed.replace(before, after)


def fixed_tools(tools):
    cfg = json.loads((ROOT/'verification/foundations-environment.json').read_bytes())
    charon, aeneas = tools/'charon/bin/charon', tools/'bin/aeneas'
    for label, path in [('charon', charon), ('aeneas', aeneas)]:
        if digest(path) != cfg[label]['binary_sha256']:
            raise ValueError('different fixed ' + label)
    return cfg['target'], charon, aeneas


def capture(variant, output, tools):
    cfg = profile()
    target, charon, aeneas = fixed_tools(tools)
    output.mkdir(mode=0o700)
    record = dict(variant=variant, commands=[], complete=False)
    try:
        archive, project = output/'source.tar', output/'source'
        head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, head], cwd=ROOT, check=True)
        project.mkdir()
        with tarfile.open(archive) as bundle:
            bundle.extractall(project, filter='data')
        for name, sha in cfg['final_capture']['source_sha256'].items():
            sources.checked(project/name, sha)
        rust = selected((project/SOURCE).read_bytes(), variant)
        (project/SOURCE).write_bytes(rust)
        env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_BUILD_JOBS='4',
                   CARGO_INCREMENTAL='0', CARGO_TARGET_DIR=str(output/'target'))
        env.pop('RUSTFLAGS', None)
        env.pop('CARGO_ENCODED_RUSTFLAGS', None)
        flags = [arg for key, flag in [('start_from', '--start-from'), ('include', '--include'), ('opaque', '--opaque')]
                 for pattern in cfg['charon_options'][key] for arg in (flag, pattern)]
        ir, gen = output/'actual.llbc', output/'generated'
        gen.mkdir()
        command(record, env, project, output, 'charon', [charon, 'cargo', '--preset=aeneas', '--error-on-warnings',
                '--sysroot', 'default', *flags, '--dest-file', ir, '--', '--manifest-path',
                'controller-service/Cargo.toml', '--lib', '--locked', '--offline', '--target', target])
        declarations = check_ir(ir, rust, target, cfg)
        checksum = digest(ir)
        command(record, env, project, output, 'aeneas', [aeneas, *cfg['aeneas_options'], '-dest', gen, ir])
        functions = json.loads((gen/'translation.json').read_bytes())['functions']
        scope = cfg['charon_options']['start_from'][0].rsplit('::', 1)[0]
        for name in cfg['roots']:
            check_function_mapping(declarations, functions, scope + '::' + name, LIB, str(SOURCE), has_loop=True)
        generated_caller(gen, variant, cfg)
        if digest(ir) != checksum or (project/SOURCE).read_bytes() != rust:
            raise ValueError('reader inputs changed during translation')
        record.update(source=head, rust=hashlib.sha256(rust).hexdigest(), ir=checksum,
                      generated=generated_files(gen), complete=True)
    finally:
        (output/'result.json').write_text(json.dumps(record, indent=2) + '\n')


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--variant', required=True, choices=VARIANTS)
    cli.add_argument('--output', type=Path, required=True)
    cli.add_argument('--tools', type=Path, required=True)
    args = cli.parse_args()
    capture(args.variant, args.output.resolve(), args.tools.resolve(strict=True))
