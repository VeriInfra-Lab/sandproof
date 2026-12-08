"""Check both extracted Rust work declarations on the same physical provider and contracts."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys
import tarfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'continued-work-payload'))
from payload_sources import binding, declaration, guard, history
sys.path.insert(0, str(HERE.parent / 'continued-work-question'))
import capture_work
import replay_pair

ROOTS = {'original': 'WorkParentCase', 'local-key': 'WorkParentLocalKeyCase'}
PROVIDER = '82470b653761dc778aa7fd308389bc4a806a9287adc36ff9101a6820fccdd758'
WORK = 'controller.lifecycle_inbox.source_work.full.continuation.work'
KEY = 'controller.lifecycle_inbox.source_work.full.key'
CONSTRUCTOR = 'capture.continuation.OriginalContinueWorkRequest.from_ended_source'
MARK = b'-- GENERATED_WORK'
KEEP = b'                            key,\n'
LOCAL = b'''                            key :=
                              {
                                key
                                  with
                                  operation :=
                                    record.work.anchor.local.operation
                              },
'''


def provider_files(project):
    inputs = binding.closure(project, ['RecoveredPayloadWrong.lean'], active_view='lakefile.toml')
    guard.check_plan.check_inventory(inputs, 288, PROVIDER)
    return {name: history.sources.checked(project / name, digest) for name, digest in inputs.items()}


def admitted_provider(folder):
    project = folder / 'project'
    files = provider_files(project)
    record = json.loads((folder / 'result.json').read_bytes())
    physical = folder / 'physical'
    checked = json.loads((physical / 'checked.json').read_bytes())
    hashes = {name: capture_work.selection.digest(project / name) for name in files}
    if (record.get('complete') is not True or record['cases']['payload'].get('complete') is not True
            or checked.get('variant') != 'payload' or checked['actual']['files'] != hashes):
        raise ValueError('expected the original complete #1168 provider')
    registered = binding.load('parent_work_registered', HERE.parents[1] / 'registered.py')
    registered._saved_physical_view(checked['actual'], project, physical / 'physical-files', checked['commands'])
    return files


def captured_inputs(folder, variant, tools):
    selection = capture_work.selection
    config = capture_work.profile()
    target, charon, aeneas = selection.fixed_tools(tools)
    receipt = json.loads((folder / 'result.json').read_bytes())
    source, ir, generated = folder / 'source', folder / 'actual.llbc', folder / 'generated'
    if receipt.get('complete') is not True or receipt.get('variant') != variant:
        raise ValueError('incomplete work capture: ' + variant)
    options = config['charon_options']
    flags = [arg for key, flag in [('start_from', '--start-from'), ('include', '--include'), ('opaque', '--opaque')]
             for pattern in options[key] for arg in (flag, pattern)]
    charon_cmd = [charon, 'cargo', '--preset=aeneas', '--error-on-warnings', '--sysroot', 'default', *flags,
                  '--dest-file', ir, '--', '--manifest-path', 'controller-service/Cargo.toml', '--lib',
                  '--locked', '--offline', '--target', target]
    aeneas_cmd = [aeneas, *config['aeneas_options'], '-dest', generated, ir]
    commands = receipt['commands']
    if len(commands) != 2:
        raise ValueError('expected both raw compiler commands')
    for row, label, argv in zip(commands, ('charon', 'aeneas'), (charon_cmd, aeneas_cmd), strict=True):
        log = folder / (label + '.log')
        if (row['argv'] != list(map(str, argv)) or row['cwd'] != str(source) or row['exit_code'] != 0
                or row['log'] != str(log) or row['log_sha256'] != selection.digest(log)):
            raise ValueError('different original work capture command or log: ' + label)
    normal = (capture_work.ROOT / capture_work.SOURCE).read_bytes()
    rust = normal if variant == 'original' else capture_work.local_key(normal)
    capture_work.verify_mapping(ir, generated, rust, target, config)
    if (selection.digest(ir) != receipt['ir'] or selection.generated_files(generated) != receipt['generated']
            or hashlib.sha256(rust).hexdigest() != receipt['rust']):
        raise ValueError('work inputs changed after the original capture')
    archive = folder / 'source.tar'
    if not archive.is_file():
        archive = folder.parent / 'source.tar'
    view = json.loads(ir.read_bytes())['translated']
    owned = {}
    with tarfile.open(archive) as bundle:
        for name, checksum in config['final_capture']['source_sha256'].items():
            selection.sources.checked(capture_work.ROOT / name, checksum)
            if hashlib.sha256(bundle.extractfile(name).read()).hexdigest() != checksum:
                raise ValueError('different frozen work input in archive: ' + name)
        for entry in view['files']:
            name = entry['name'].get('Local') if entry else None
            if not name or Path(name).is_absolute():
                continue
            if '..' in Path(name).parts:
                raise ValueError('non-local workspace input in work capture: ' + name)
            current = (capture_work.ROOT / name).read_bytes()
            if bundle.extractfile(name).read() != current:
                raise ValueError('different original work archive at ' + name)
            expected = rust if name == str(capture_work.SOURCE) else current
            if (source / name).read_bytes() != expected:
                raise ValueError('different compiled work input at ' + name)
            owned[name] = hashlib.sha256(expected).hexdigest()
    return dict(ir=receipt['ir'], rust=receipt['rust'], files=owned, generated=receipt['generated'])


def changed_operation(original, wrong):
    if original.count(KEEP) != 1 or original.replace(KEEP, LOCAL) != wrong:
        raise ValueError('expected precisely the local operation in the final constructor identity')


def work_declaration(module):
    declarations = replay_pair.DECL.findall(module)
    if len(declarations) != 1:
        raise ValueError('expected one complete work declaration')
    return declarations[0]


def install(body, template):
    function = work_declaration(body)
    if template.count(MARK) != 1:
        raise ValueError('expected one complete work insertion point')
    installed = template.replace(MARK, function.rstrip(b'\n'))
    if work_declaration(installed) != function:
        raise ValueError('installed work declaration differs from fixed Aeneas output')
    return installed


def compose(provider, body, variant):
    files = dict(provider)
    for symbol, name in ((KEY, 'RecordKeyActual.lean'), (CONSTRUCTOR, 'SourceEndAccessorView.lean')):
        if declaration(body, symbol) != declaration(provider[name], symbol):
            raise ValueError('different extracted provider for ' + symbol)
    files.update({path.stem: path.read_bytes() for path in HERE.glob('*.lean.in')})
    files['WorkParentActual.lean'] = install(body, files['WorkParentActual.lean'])
    result = history.select(files, ROOTS[variant])
    if variant == 'local-key':
        forbidden = {'WorkParentPrefix.lean', 'WorkParentConstruction.lean', 'WorkParentCase.lean'}
    else:
        forbidden = {'WorkParentLocalKeyCase.lean'}
    if forbidden & result.keys():
        raise ValueError('mixed the normal and wrong proof environments')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('payload', 'captures', 'native', 'control-native', 'tools', 'packages', 'lean-mcp', 'output'):
        parser.add_argument('--' + flag, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    out = args.output.resolve()
    out.mkdir(mode=0o700)
    record = dict(complete=False, cases={}, commands=[], ning_acceptance=False)
    try:
        files = admitted_provider(args.payload.resolve(strict=True))
        tools = args.tools.resolve(strict=True)
        pair = args.captures.resolve(strict=True)
        captures = {variant: pair / variant for variant in ROOTS}
        record['captures'] = {v: captured_inputs(directory, v, tools) for v, directory in captures.items()}
        control = binding.load('parent_work_control_probes', HERE.parent / 'continued-work-control/native.py')
        native = args.control_native.resolve(strict=True)
        control_record = json.loads((native / 'result.json').read_bytes())
        control.read_logs(control_record, native)
        if control_record['cases']['original']['rust'] != record['captures']['original']['rust']:
            raise ValueError('the counted native prefix and the extracted parent have different source')
        replay = out / 'replay'
        replay_pair.replay(captures, args.native.resolve(strict=True), tools, replay)
        record['commands'].extend(json.loads((replay / 'result.json').read_bytes())['commands'])
        raw = {variant: (replay / variant / capture_work.LIB / 'Funs.lean').read_bytes() for variant in ROOTS}
        changed_operation(work_declaration(raw['original']), work_declaration(raw['local-key']))
        packages = args.packages.resolve(strict=True)
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
        for variant, root in ROOTS.items():
            case = out / variant
            case.mkdir()
            project = case / 'project'
            inputs = history.leaf.write_project(project, compose(files, raw[variant], variant), root,
                                                 'unload-work-parent', packages, args.lean_mcp.resolve(strict=True))
            binding.write_json(case / 'inputs.json', dict(root=root, files=inputs))
            audit = binding.check(project, variant, inputs, case / 'physical', root=root)
            physical = json.loads((case / 'physical/checked.json').read_bytes())
            record['commands'].extend(physical['commands'])
            record['cases'][variant] = dict(audit, complete=True)
        record['complete'] = True
    finally:
        binding.write_json(out / 'result.json', record)


if __name__ == '__main__':
    main()
