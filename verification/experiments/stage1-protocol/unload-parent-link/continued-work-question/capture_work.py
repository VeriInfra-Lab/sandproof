"""Fresh Charon/Aeneas extraction of the actual continued-work constructor call."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

from work_input import HERE, ROOT, SOURCE, local_key

sys.path.insert(0, str(HERE.parent/'continued-record-binding'))
from binding_capture import selection

CRATE = 'sandproof_controller_service'
CORE = 'sandbox_controller_core'
WORK = CRATE + '::controller::lifecycle_inbox::source_work'
ROOT_FN = WORK + '::full::continuation::work'
LIB = 'SandproofRecoveredContinueWork'
VARIANTS = ('original', 'local-key')


def profile():
    profile = selection.profile()
    profile['roots'] = ['work']
    options = profile['charon_options']
    options['start_from'] = [ROOT_FN]
    options['include'] = [
        ROOT_FN, WORK + '::full::key', CRATE + '::JournalError',
        WORK + '::SourceWorkRecord', WORK + '::SourceAnchor', WORK + '::SourceWork', WORK + '::full::CaptureWork',
        CRATE + '::controller::internal_inbox::model::InternalLocalBinding',
        CRATE + '::controller::lifecycle_inbox::readiness::NativeCreateSnapshot',
        CRATE + '::capture::continuation::OriginalContinueWorkRequest',
        CRATE + '::capture::continuation::*::from_ended_source',
        CORE + '::model::OperationPlan', CORE + '::model::OperationKey', CORE + '::model::SandboxRecord',
        CORE + '::capture::CaptureHandoff', CORE + '::capture::continuation::OriginalContinuation',
        CORE + '::capture::continuation::OriginalContinueIdentity',
    ]
    profile['aeneas_options'] = [LIB if item == selection.LIB else item for item in profile['aeneas_options']]
    return profile


def verify_mapping(ir, generated, rust, target, config):
    decls = selection.check_ir(ir, rust, target, config)
    functions = json.loads((generated/'translation.json').read_bytes())['functions']
    selection.check_function_mapping(decls, functions, ROOT_FN, LIB, str(SOURCE), has_loop=False)


def extract(variant, output, tools):
    config = profile()
    target, charon, aeneas = selection.fixed_tools(tools)
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    output.mkdir(mode=0o700)
    record = dict(variant=variant, source=head, complete=False, commands=[])
    try:
        archive, source = output/'source.tar', output/'source'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, head], cwd=ROOT, check=True)
        source.mkdir()
        with tarfile.open(archive) as stream:
            stream.extractall(source, filter='data')
        for name, checksum in config['final_capture']['source_sha256'].items():
            selection.sources.checked(source/name, checksum)
        original = (source/SOURCE).read_bytes()
        rust = local_key(original) if variant == 'local-key' else original
        (source/SOURCE).write_bytes(rust)
        env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_INCREMENTAL='0', CARGO_BUILD_JOBS='2',
                   CARGO_TARGET_DIR=str(output/'target'))
        env.pop('RUSTFLAGS', None)
        env.pop('CARGO_ENCODED_RUSTFLAGS', None)
        flags = [a for key, flag in [('start_from', '--start-from'), ('include', '--include'), ('opaque', '--opaque')]
                 for pattern in config['charon_options'][key] for a in (flag, pattern)]
        ir, generated = output/'actual.llbc', output/'generated'
        generated.mkdir()
        selection.command(record, env, source, output, 'charon', [charon, 'cargo', '--preset=aeneas',
                          '--error-on-warnings', '--sysroot', 'default', *flags, '--dest-file', ir, '--',
                          '--manifest-path', 'controller-service/Cargo.toml', '--lib', '--locked', '--offline',
                          '--target', target])
        checksum = selection.digest(ir)
        selection.command(record, env, source, output, 'aeneas',
                          [aeneas, *config['aeneas_options'], '-dest', generated, ir])
        verify_mapping(ir, generated, rust, target, config)
        if selection.digest(ir) != checksum or (source/SOURCE).read_bytes() != rust:
            raise ValueError('continued-work input changed during extraction')
        record.update(complete=True, rust=selection.digest(source/SOURCE), ir=checksum,
                      generated=selection.generated_files(generated))
    finally:
        (output/'result.json').write_text(json.dumps(record, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--variant', choices=VARIANTS, required=True)
    for name in ('output', 'tools'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    extract(args.variant, args.output.resolve(), args.tools.resolve(strict=True))
