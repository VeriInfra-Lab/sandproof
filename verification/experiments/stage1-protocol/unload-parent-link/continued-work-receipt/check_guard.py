"""Admit the record getter, its counterexample, and the real End receipt comparator."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

import caller_view
import current_caller
from guard_input import END, HERE, PARENT, ROOT, wrong_end
sys.path.insert(0, str(PARENT))
import accessor_provider as accessor
import check_plan

WRONG = 'receipt-no-request-as-returned'
ROOTS = {'original': 'RecoveredReceiptCase', WRONG: 'RecoveredReceiptWrong'}
PARENT_SHA = 'e5ece7242762959fc14805e5c0d113ee996af07af36913834382aa18253bc83c'
WRONG_SHA = 'd1fdcfb18a68b94965fdf38de1fa4b6378a4bf1c72318117c3de907ae9297cfb'
HISTORY = check_plan.binding.HISTORY


def merged_normal(project, variant, provider):
    inventory = check_plan.binding.closure(project, ['RecoveredQuestionConstructor.lean'], active_view='lakefile.toml')
    check_plan.check_inventory(inventory, 270, PARENT_SHA)
    files = {n: HISTORY.sources.checked(project/n,h) for n,h in inventory.items()}
    if variant == WRONG:
        wrong = check_plan.binding.closure(provider, ['SourceEndAccessorReceiptNegative.lean'], active_view='lakefile.toml')
        check_plan.check_inventory(wrong, 217, WRONG_SHA)
        if len(files.keys() & wrong.keys()) != 211:
            raise ValueError('the original and wrong getters do not share the expected 211 files')
        for name, checksum in wrong.items():
            data = accessor.normalized(name, HISTORY.sources.checked(provider/name, checksum))
            if files.setdefault(name, data) != data:
                raise ValueError('changed shared input for the wrong reader: ' + name)
    return files


def compose(files, variant, captured):
    files = dict(files)
    caller_view.install(files, HISTORY, captured)
    for p in HERE.glob('*.lean.in'):
        files[p.stem] = p.read_bytes()
    return HISTORY.select(files, ROOTS[variant])


def admitted(files, original, wrong, variant, project, output):
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        clean = Path(tmp)
        archive = clean/'validator.tar'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, accessor.REVISION, 'verification',
                        'tools', 'scripts', 'lean-toolchain', 'lake-manifest.json'], cwd=ROOT, check=True)
        with tarfile.open(archive) as bundle:
            bundle.extractall(clean, filter='data')
        validator = check_plan.binding.load('receipt_getter_validator', clean/HERE.parent.relative_to(ROOT)/
                                             'source-end-accessor/validation.py')
        _, reference = validator.current(original, 'original')
        accessor.checked_rust(original, 'original')
        normal = (original/'source'/END).read_bytes()
        actual, generated = original, reference
        body_page = 'SourceEndReceiptView.lean'
        if variant == WRONG:
            _, generated = validator.current(wrong, WRONG)
            accessor.checked_rust(wrong, 'original')  # The constructor Rust is unchanged for this getter variant.
            validator.same_interfaces(reference, generated, WRONG, project)
            actual = wrong
            body_page = 'SourceEndReceiptWrong.lean'
        staged = (actual/'source'/END).read_bytes()
        if staged != (wrong_end(normal) if variant == WRONG else normal):
            raise ValueError('unexpected change to the staged End reader')
        file, = [f for f in json.loads((actual/'actual.llbc').read_bytes())['translated']['files']
                 if f and f['name'].get('Local') == str(END)]
        if file['contents'].encode() != staged:
            raise ValueError('Charon saw a different End reader')
        parsed = validator.parsed(generated['Funs'])
        public = 'SourceEndAccessorReceiptWrong.lean' if variant == WRONG else 'SourceEndAccessorView.lean'
        if files[body_page].count(parsed[validator.ROOT]) != 1 or files[public].count(parsed[validator.PUBLIC]) != 1:
            raise ValueError('the actual getter and its entire receipt body must match the installed declarations')
    source = (ROOT/END).read_bytes()
    return hashlib.sha256(wrong_end(source) if variant == WRONG else source).hexdigest()


def main():
    import caller_capture
    from unload_audit_driver import load
    native = load(HERE/'native.py')
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('question-original', 'accessor-original', 'accessor-wrong', 'accessor-wrong-project', 'native',
                 'output', 'packages', 'lean-mcp', 'tools'):
        parser.add_argument('--'+name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    output = args.output.resolve()
    output.mkdir(mode=0o700)
    parent = args.question_original.resolve(strict=True)
    normal = args.accessor_original.resolve(strict=True)
    other = args.accessor_wrong.resolve(strict=True)
    other_project = args.accessor_wrong_project.resolve(strict=True)
    packages = args.packages.resolve(strict=True)
    mcp = args.lean_mcp.resolve(strict=True)
    host = args.native.resolve(strict=True)
    os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
    result = dict(complete=False, commands=[], cases={}, ning_acceptance=False)
    try:
        receipt = json.loads((parent/'result.json').read_bytes())
        if receipt.get('complete') is not True or receipt.get('variant') != 'original':
            raise ValueError('expected the completed normal recovered-question root')
        capture = caller_capture.capture(output/'comparison', args.tools.resolve(strict=True))
        result['commands'].extend(capture['commands'])
        captured, _ = current_caller.read(output/'comparison')
        getter_hashes = {}
        for variant, root in ROOTS.items():
            folder = output/variant
            folder.mkdir()
            files = merged_normal(parent/'project', variant, other_project)
            getter_hashes[variant] = admitted(files, normal, other, variant, other_project, folder)
            project = folder/'project'
            inputs = HISTORY.leaf.write_project(project, compose(files, variant, captured), root, 'unload-receipt-guard',
                                                 packages, mcp)
            check_plan.binding.write_json(folder/'inputs.json', dict(root=root, files=inputs))
            actual = check_plan.binding.check(project, variant, inputs, folder/'physical', root=root)
            checked = json.loads((folder/'physical/checked.json').read_bytes())
            result['commands'].extend(checked['commands'])
            result['cases'][variant] = dict(actual, complete=True)
        native.read_logs(json.loads((host/'result.json').read_bytes()), host, getter_hashes)
        result['getters'] = getter_hashes
        result['complete'] = True
    finally:
        check_plan.binding.write_json(output/'result.json', result)


if __name__ == '__main__':
    main()
