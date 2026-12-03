"""Check the two Rust parents on identical generated types, calls, row and World."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / name) for name in ('continued-row-validation', 'continued-work-control')]
import capture_row as row
import check_row
from control_input import EARLY, work_source
from joint_view import common_files, modules

native = check_row.load(HERE.parent / 'continued-work-control/native.py')
leaf = check_row.leaf
selection = row.work.selection
ROOT = 'SavedOrderWitness'
FUNS = row.LIB + '/Funs.lean'
SYMBOL = 'controller.lifecycle_inbox.source_work.full.continuation.work'


def project_parent(original, wrong, namespace, retained_prefix):
    marker = ('/-- [' + row.work.ROOT_FN + ']:').encode()
    ending = ('\nend ' + row.LIB + '\n').encode()
    bodies = []
    for data in (original, wrong):
        if data.count(marker) != 1 or not data.endswith(ending):
            raise ValueError('expected the last complete work declaration in both generated files')
        prefix, declaration = data.removesuffix(ending).split(marker)
        if declaration.count(b'\ndef ') != 1 or ('\ndef ' + SYMBOL + '\n').encode() not in declaration:
            raise ValueError('unexpected declaration in the generated work suffix')
        bodies.append((prefix, marker + declaration))
    if retained_prefix(bodies[0][0]) != bodies[1][0] or bodies[0][1] == bodies[1][1]:
        raise ValueError('expected only the work declaration to change')
    # Put the complete second declaration in a nested namespace. Its original calls
    # resolve in SandproofJointRow; both parents use one validator and one set of types.
    return (b'import SandproofJointRow.Funs\n\nopen Aeneas Aeneas.Std Result ControlFlow Error\n'
            + f'namespace SandproofJointRow.{namespace}\nvariable [Representations] [Calls]\n\n'.encode()
            + bodies[1][1] + f'\nend SandproofJointRow.{namespace}\n'.encode())


def wrong_parent(original, early):
    return project_parent(original, early, 'SavedOrderEarly', lambda prefix: prefix)


def capture(original, correct, original_ir, compiled, tools, folder, *, variant=EARLY,
            component=HERE, project_parent=wrong_parent, changed_interfaces=()):
    folder.mkdir()
    src = folder / 'source'
    src.mkdir()
    archive = original / 'source.tar'
    with tarfile.open(archive) as bundle:
        bundle.extractall(src, filter='data')
    parent = src / row.PARENT
    previous = parent.read_bytes()
    moved = work_source(previous, variant)
    if (compiled['cases']['original']['rust'] != hashlib.sha256(previous).hexdigest()
            or compiled['cases'][variant]['rust'] != hashlib.sha256(moved).hexdigest()):
        raise ValueError('the two SQLite readers must compile the same selected parents')
    parent.write_bytes(moved)
    (folder / 'generated').mkdir()
    rec = dict(complete=False, variant=variant, commands=[], source=correct['source'],
               archive=correct['archive'], parent=selection.digest(parent), profile=row.profile())
    try:
        env = dict(os.environ, CARGO_INCREMENTAL='0', CARGO_NET_OFFLINE='true', CARGO_TARGET_DIR=str(folder / 'target'))
        for flag in ('CARGO_ENCODED_RUSTFLAGS', 'RUSTFLAGS'):
            env.pop(flag, None)
        target, commands = row.action.commands(folder, tools, rec['profile'])
        for label, argv in commands:
            selection.command(rec, env, src, folder, label, argv)
        ir = folder / 'actual.llbc'
        data = json.loads(ir.read_bytes())
        view = data['translated']
        opts = view['options']
        if (data['has_errors'] or any(opts[k] != value for k, value in rec['profile']['charon_options'].items())
                or any(opts[k] for k in ('exclude', 'start_from_if_exists', 'no_typecheck', 'skip_borrowck', 'ullbc'))
                or [v['key'] for v in view['target_information']] != [target]):
            raise ValueError('unexpected work mutation LLBC options or target')
        def local_sources(translated):
            rows = [(f['name']['Local'], f['contents']) for f in translated['files']
                    if f and 'Local' in f['name'] and not Path(f['name']['Local']).is_absolute()]
            if len(dict(rows)) != len(rows) or any('..' in Path(n).parts for n, _ in rows):
                raise ValueError('ambiguous local compiler source')
            return dict(rows)
        normal, wrong = map(local_sources, (original_ir, view))
        if normal.keys() != wrong.keys() or normal[str(row.PARENT)] != previous.decode():
            raise ValueError('different local input inventory or missing embedded parent')
        with tarfile.open(archive) as bundle:
            for name, content in normal.items():
                expected = moved if name == str(row.PARENT) else bundle.extractfile(name).read()
                if ((src / name).read_bytes() != expected
                        or wrong[name] != (expected.decode() if content is not None else None)):
                    raise ValueError('unexpected compiler input: ' + name)
        generated = selection.generated_files(folder / 'generated')
        expected = json.loads((component / 'generated-inputs.json').read_bytes())
        if generated != expected or any(generated[n] != correct['generated'][n] for n in generated
                                        if n not in (FUNS, 'translation.json', *changed_interfaces)):
            raise ValueError('unexpected generated declaration, type or external interface')
        mapping = json.loads((folder / 'generated/translation.json').read_bytes())['functions']
        for symbol, source in ((row.work.ROOT_FN, row.PARENT), (row.VALIDATE, row.VALIDATOR),
                               (row.BINDING, row.VALIDATOR), (row.work.WORK + '::full::key', row.FULL)):
            selection.check_function_mapping(view['fun_decls'], mapping, symbol, row.LIB, str(source))
        actual = project_parent((original / 'generated' / FUNS).read_bytes(), (folder / 'generated' / FUNS).read_bytes())
        if selection.digest(archive) != correct['archive']:
            raise ValueError('the shared source archive changed')
        rec.update(complete=True, ir=selection.digest(ir), generated=generated, local_sources=sorted(normal))
        return actual
    finally:
        leaf.write_json(folder / 'result.json', rec)


def check(original, controls, tools, packages, mcp, out):
    out.mkdir(mode=0o700)
    compiled = json.loads((controls / 'result.json').read_bytes())
    native.read_logs(compiled, controls)
    correct, ir, _ = row.read(original, 'original', tools)
    if correct['source'] != subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=row.ROOT, text=True).strip():
        raise ValueError('run the original capture on this candidate commit')
    actual = capture(original, correct, ir, compiled, tools, out / EARLY)
    files = common_files() | modules(original, correct['generated'])
    for name in ('RowValidationSpec', 'RowValidationProof'):
        files[name + '.lean'] = (row.HERE / (name + '.lean.in')).read_bytes()
    files['WorkOutcomes.lean'] = (HERE.parent / 'continued-work-outcomes/WorkOutcomes.lean.in').read_bytes()
    files['SavedOrderActual.lean'] = actual
    for name in ('SavedOrderProof', ROOT):
        files[name + '.lean'] = (HERE / (name + '.lean.in')).read_bytes()
    project = out / 'project'
    expected = leaf.write_project(project, files, ROOT, 'unload-saved-order', packages, mcp)
    os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(packages)
    result = leaf.check(project, EARLY, expected, out / 'physical', root=ROOT)
    if row.read(original, 'original', tools)[0] != correct:
        raise ValueError('the original joint capture changed')
    native.read_logs(compiled, controls)
    leaf.write_json(out / 'result.json', dict(complete=True, source=correct['source'], archive=correct['archive'],
                                              cases={EARLY: dict(result, complete=True)},
                                              commands=json.loads((out / 'physical/checked.json').read_bytes())['commands']
                                              + json.loads((out / EARLY / 'result.json').read_bytes())['commands']))


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    for flag in ('original', 'native', 'tools', 'packages', 'lean-mcp', 'output'):
        cli.add_argument('--' + flag, type=Path, required=True)
    args = cli.parse_args()
    os.umask(0o077)
    check(*(p.resolve(strict=True) for p in (args.original, args.native, args.tools, args.packages, args.lean_mcp)),
          args.output.resolve())
