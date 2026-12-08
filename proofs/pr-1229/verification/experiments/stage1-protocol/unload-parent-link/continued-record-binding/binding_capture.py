"""Read the original #1163 capture or extract the exact operation-omission caller."""
import json
import os
import subprocess
import sys
import tarfile

from binding_mutation import HERE, ROOT, SOURCE, ignore_operation

sys.path.insert(0, str(HERE.parent/'continued-record-selection'))
import capture as selection

VARIANTS = ('original', 'ignore-operation')


RETAINED = '              val2.work.anchor.local «local»'.encode()
REPLACED = ('              { val2.work.anchor.local with operation := «local».operation }\n'
            '              «local»').encode()


def wrong_type_order(original):
    # The first access to operation changes Aeneas's discovery order for these IDs.
    # Move only their complete pinned declarations, including attributes and locations.
    blocks = original.split(b'\n\n')
    names = (b'SandboxId', b'TenantId', b'OperationId')
    indexes = []
    for name in names:
        header = b'/-- [sandbox_controller_core::ids::' + name + b']\n'
        matches = [i for i, block in enumerate(blocks) if block.startswith(header)]
        if len(matches) != 1:
            raise ValueError('expected one external declaration for ' + name.decode())
        indexes.append(matches[0])
    start = indexes[0]
    if indexes != [start, start + 1, start + 2]:
        raise ValueError('different frozen external ID order')
    blocks.insert(start, blocks.pop(start + 2))
    return b'\n\n'.join(blocks)


def read_generated(directory, variant, cfg):
    if variant == 'original':
        return selection.generated_caller(directory, variant, cfg)
    frozen = cfg['original_lean']
    expected = {'translation.json'} | {selection.LIB+'/'+name for name in frozen}
    if variant != 'ignore-operation' or set(selection.generated_files(directory)) != expected:
        raise ValueError('different local-binding generated file set')
    for name, checksum in frozen.items():
        before = selection.sources.checked(selection.sources.READER/'extraction'/name, checksum)
        after = (directory/selection.LIB/name).read_bytes()
        if name == 'Funs.lean':
            original, changed = selection.sources.ready_body(before), selection.sources.ready_body(after)
            if original.count(RETAINED) != 1 or original.replace(RETAINED, REPLACED) != changed:
                raise ValueError('expected only the operation substitution in the changed complete ready_records declaration')
            before = before.replace(original, changed, 1)
        if name == 'TypesExternal_Template.lean':
            if wrong_type_order(before) != after:
                raise ValueError('unexpected external ID declarations or order')
            continue
        if selection.POSITION.sub(rb'\1#', before) != selection.POSITION.sub(rb'\1#', after):
            raise ValueError('unexpected change outside the local-binding caller: ' + name)
    return (directory/selection.LIB/'Funs.lean').read_bytes()


def check_mapping(ir, generated, variant, target, cfg):
    rust = (ROOT/SOURCE).read_bytes()
    if variant == 'ignore-operation':
        rust = ignore_operation(rust)
    decls = selection.check_ir(ir, rust, target, cfg)
    functions = json.loads((generated/'translation.json').read_bytes())['functions']
    scope = cfg['charon_options']['start_from'][0].rsplit('::', 1)[0]
    for name in cfg['roots']:
        selection.check_function_mapping(decls, functions, scope+'::'+name, selection.LIB, str(SOURCE), has_loop=True)
    return read_generated(generated, variant, cfg)


def extract_wrong(output, tools, record):
    cfg = selection.profile()
    target, charon, aeneas = selection.fixed_tools(tools)
    output.mkdir(mode=0o700)
    source, archive = output/'source', output/'source.tar'
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    subprocess.run(['git', 'archive', '--format=tar', '-o', archive, head], cwd=ROOT, check=True)
    source.mkdir()
    with tarfile.open(archive) as bundle:
        bundle.extractall(source, filter='data')
    for name, checksum in cfg['final_capture']['source_sha256'].items():
        selection.sources.checked(source/name, checksum)
    rust = ignore_operation((source/SOURCE).read_bytes())
    (source/SOURCE).write_bytes(rust)
    env = dict(os.environ, CARGO_NET_OFFLINE='true', CARGO_BUILD_JOBS='4',
               CARGO_INCREMENTAL='0', CARGO_TARGET_DIR=str(output/'target'))
    env.pop('RUSTFLAGS', None)
    env.pop('CARGO_ENCODED_RUSTFLAGS', None)
    flags = [arg for key, flag in [('start_from', '--start-from'), ('include', '--include'), ('opaque', '--opaque')]
             for pattern in cfg['charon_options'][key] for arg in (flag, pattern)]
    ir, gen = output/'actual.llbc', output/'generated'
    gen.mkdir()
    selection.command(record, env, source, output, 'charon', [charon, 'cargo', '--preset=aeneas', '--error-on-warnings',
                      '--sysroot', 'default', *flags, '--dest-file', ir, '--', '--manifest-path',
                      'controller-service/Cargo.toml', '--lib', '--locked', '--offline', '--target', target])
    checksum = selection.digest(ir)
    selection.command(record, env, source, output, 'aeneas', [aeneas, *cfg['aeneas_options'], '-dest', gen, ir])
    raw = check_mapping(ir, gen, 'ignore-operation', target, cfg)
    if selection.digest(ir) != checksum or (source/SOURCE).read_bytes() != rust:
        raise ValueError('binding caller inputs changed during extraction')
    record.update(source=head, ir=checksum, rust=selection.digest(source/SOURCE), generated=selection.generated_files(gen))
    return raw


def replay_original(capture, output, tools, record):
    """The original IR belongs to the #1163 normal caller on the same Rust input."""
    target, _, aeneas = selection.fixed_tools(tools)
    cfg = selection.profile()
    ir, generated = capture/'actual.llbc', capture/'generated'
    receipt = json.loads((capture/'result.json').read_bytes())
    checksum = selection.digest(ir)
    files = selection.generated_files(generated)
    if (receipt.get('complete') is not True or receipt.get('variant') != 'original'
            or receipt.get('rust') != selection.digest(ROOT/SOURCE) or receipt.get('ir') != checksum
            or receipt.get('generated') != files):
        raise ValueError('expected the complete original record-selection capture')
    out = output/'retranslated'
    out.mkdir()
    selection.command(record, os.environ, ROOT, output, 'original-aeneas', [aeneas, *cfg['aeneas_options'],
                      '-dest', out, ir])
    if selection.digest(ir) != checksum or selection.generated_files(out) != files:
        raise ValueError('original reader does not reproduce with the fixed Aeneas')
    raw = check_mapping(ir, out, 'original', target, cfg)
    record.update(ir=checksum, rust=receipt['rust'], generated=files)
    return raw
