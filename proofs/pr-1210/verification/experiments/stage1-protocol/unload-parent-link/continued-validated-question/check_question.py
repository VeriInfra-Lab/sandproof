"""Bind one decoded row, validator, World and getter to both actual work parents."""
import argparse
import json
import os
from pathlib import Path
import re
import sys

import capture_validator as validator
from validated_view import HERE, modules

sys.path.insert(0, str(HERE.parent / 'continued-work-fields'))
import check_fields as fields

parent, getter, history = fields.parent, fields.getter, fields.history
row = validator.row
native = fields.binding.load('validated_question_native', HERE / 'native.py')
MATCHER = ('MatchedActionProof', 311, 'f13a342594bc643c36c2bb31cc000b2ffff6dddcf0cb687ee735ca1139a1b3ef')
ROOTS = {'original': 'ValidatedQuestion', 'local-key': 'ValidatedQuestionWrong'}


def definition(data, name):
    pattern = rb'^def\s+' + re.escape(name.encode()) + rb'\s.*?(?=\n\n|\nend\b|\Z)'
    matches = re.findall(pattern, data, re.S | re.M)
    if len(matches) != 1:
        raise ValueError('expected one complete generated definition: ' + name)
    return matches[0]


def reservations(material, end):
    manifest = json.loads((HERE / 'inputs.json').read_bytes())
    for name, digest in manifest['reservation_rust'].items():
        history.sources.checked(row.ROOT / name, digest)
    return {name: history.sources.checked((material if name.startswith('FullMaterial') else end) / name, digest)
            for name, digest in manifest['reservation'].items()}


def checked_views(provider, joint, capture, work_dirs, controls, tools):
    original = row.read(joint, 'original', tools)[0]
    selected = validator.read(capture, tools)
    if any(original[k] != selected[k] for k in ('archive', 'source')):
        raise ValueError('the two row extractions must use one source archive')
    sig = json.loads((capture / 'generated/translation.json').read_bytes())['functions']
    hooks = [x for x in sig if x['rust_name'].startswith(row.VALIDATE + '::') and x['lean_name'].endswith('.call_once')]
    name = 'controller.lifecycle_inbox.source_work.full.validate.validate_record'
    a = (joint / 'generated' / row.LIB / 'Funs.lean').read_bytes()
    b = (capture / 'generated' / validator.LIB / 'Funs.lean').read_bytes()
    callbacks = [x['lean_name'].removeprefix(validator.LIB + '.') for x in hooks]
    for sym in [name, parent.KEY, *callbacks, *(n.removesuffix('.call_once') for n in callbacks)]:
        if definition(a, sym) != definition(b, sym):
            raise ValueError('different joint and single-root definition: ' + sym)
    for sym in callbacks:
        closure = sym.split('.Insts.')[0]
        types = [(folder / 'generated' / lib / 'Types.lean').read_bytes()
                 for folder, lib in ((joint, row.LIB), (capture, validator.LIB))]
        if definition(types[0], closure) != definition(types[1], closure):
            raise ValueError('different validator closure type: ' + closure)
    for sym, page in ((parent.CONSTRUCTOR, 'SourceEndAccessorView.lean'),
                      (parent.KEY, 'RecordKeyActual.lean'),
                      ('controller.lifecycle_inbox.source_work.SourceWork.request', 'SourceFullBindingView.lean'),
                      ('controller.lifecycle_inbox.source_work.full.validate.full_binding', 'SourceFullBindingView.lean')):
        if definition(a, sym) != definition(provider[page], sym):
            raise ValueError('different captured provider definition: ' + sym)

    parents = {}
    for variant, folder in work_dirs.items():
        receipt = parent.captured_inputs(folder, variant, tools)
        archive = folder / 'source.tar'
        if not archive.is_file():
            archive = folder.parent / 'source.tar'
        if (receipt['rust'] != controls['cases'][variant]['rust']
                or row.work.selection.digest(archive) != selected['archive']):
            raise ValueError('different native or archived parent: ' + variant)
        raw = (folder / 'generated' / row.work.LIB / 'Funs.lean').read_bytes()
        parents[variant] = parent.work_declaration(raw)
    parent.replay_pair.compare_outputs(work_dirs['original'] / 'generated', work_dirs['local-key'] / 'generated')
    actual = provider['WorkParentActual.lean']
    normal, wrong = parents['original'], parents['local-key']
    if parent.work_declaration(actual) != normal or parent.work_declaration(a) != normal:
        raise ValueError('different complete parent in the matcher, row or work capture')
    local = fields.local_view(actual, actual.replace(normal, wrong))
    return modules(capture) | {'GetterConstructionLocalView.lean': local}


def compose(provider, views, side, variant):
    files = dict(provider)
    pages = {p.stem: p.read_bytes() for p in HERE.glob('*.lean.in') if p.name != 'RowBindings.lean.in'}
    for additions in (views, side, pages):
        if files.keys() & additions.keys():
            raise ValueError('proof would shadow a supplied declaration')
        files.update(additions)
    return history.select(files, ROOTS[variant])


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ('matcher', 'material-project', 'end-project', 'joint', 'validator', 'work', 'native',
                 'tools', 'packages', 'lean-mcp', 'output'):
        cli.add_argument('--' + name, type=Path, required=True)
    a = cli.parse_args()
    opts = {k: v.resolve(strict=k != 'output') for k, v in vars(a).items()}
    out = opts['output']
    os.umask(0o077)
    out.mkdir(mode=0o700)
    result = dict(complete=False, commands=[], cases={}, ning_acceptance=False)
    try:
        controls = json.loads((opts['native'] / 'result.json').read_bytes())
        native.read_logs(controls, opts['native'])
        os.environ['SANDPROOF_FORMAL_PACKAGES'] = str(opts['packages'])
        provider = getter.admitted(opts['matcher'], 'original', MATCHER)
        sources = reservations(opts['material_project'], opts['end_project'])
        work = {v: opts['work'] / v for v in ROOTS}
        views = checked_views(provider, opts['joint'], opts['validator'], work, controls, opts['tools'])
        for variant, root in ROOTS.items():
            case = out / variant
            case.mkdir()
            project = case / 'project'
            inputs = history.leaf.write_project(project, compose(provider, views, sources, variant), root,
                                               'unload-validated-question', opts['packages'], opts['lean_mcp'])
            fields.binding.write_json(case / 'inputs.json', dict(root=root, files=inputs))
            physical = case / 'physical'
            checked = fields.binding.check(project, variant, inputs, physical, root=root)
            result['commands'].extend(json.loads((physical / 'checked.json').read_bytes())['commands'])
            result['cases'][variant] = dict(checked, complete=True)
        native.read_logs(controls, opts['native'])
        result['complete'] = True
    finally:
        fields.binding.write_json(out / 'result.json', result)


if __name__ == '__main__':
    main()
