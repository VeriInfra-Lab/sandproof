"""Recheck the two actual work captures against the compiled native variants."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re

from capture_work import LIB, VARIANTS, profile, selection, verify_mapping
from work_input import HERE, ROOT, SOURCE, local_key
from unload_audit_driver import load

native = load(HERE/'native.py')

HEADER = rb'^def\s+controller\.lifecycle_inbox\.source_work\.full\.continuation\.work\n'
DECL = re.compile(HEADER + rb'.*?(?=\n(?:/--|end\b|def\b|attribute\b))', re.MULTILINE | re.DOTALL)


def compare_outputs(original, wrong):
    paths = lambda directory: {p.relative_to(directory) for p in directory.rglob('*.lean')}
    expected = paths(original)
    funs = Path(LIB)/'Funs.lean'
    if paths(wrong) != expected or funs not in expected:
        raise ValueError('the two continued-work generated module sets differ')
    for path in sorted(expected):
        a, b = (directory/path for directory in (original, wrong))
        before, after = a.read_bytes(), b.read_bytes()
        if path == funs:
            left, right = DECL.findall(before), DECL.findall(after)
            if len(left) != 1 or len(right) != 1 or left == right:
                raise ValueError('expected a single changed complete work declaration')
            before = DECL.sub(b'CHECKED_WORK', before)
            after = DECL.sub(b'CHECKED_WORK', after)
        if selection.POSITION.sub(rb'\1#', before) != selection.POSITION.sub(rb'\1#', after):
            raise ValueError('changed a generated declaration outside the intended work function: ' + str(path))


def replay(captures, native_dir, tools, output):
    cfg = profile()
    target, _, aeneas = selection.fixed_tools(tools)
    receipt = json.loads((native_dir/'result.json').read_bytes())
    if (receipt.get('complete') is not True or receipt.get('setup') != native.SETUP or receipt.get('test') != native.READ
            or receipt.get('fragment') != selection.digest(native.HERE/'native.rs.in')
            or set(receipt.get('cases', {})) != set(native.CASES)):
        raise ValueError('expected all three completed native observations')
    output.mkdir(mode=0o700)
    audit = dict(complete=False, commands=[])
    try:
        original = (ROOT/SOURCE).read_bytes()
        hashes = {}
        for variant in VARIANTS:
            capture = captures[variant]
            ir, generated = capture/'actual.llbc', capture/'generated'
            raw = json.loads((capture/'result.json').read_bytes())
            files = selection.generated_files(generated)
            checksum = selection.digest(ir)
            if (raw.get('complete') is not True or raw.get('variant') != variant
                    or raw['generated'] != files or raw['ir'] != checksum):
                raise ValueError('incomplete work capture in ' + variant)
            folder = output/variant
            folder.mkdir()
            selection.command(audit, os.environ, ROOT, output, variant + '-aeneas',
                              [aeneas, *cfg['aeneas_options'], '-dest', folder, ir])
            if selection.digest(ir) != checksum or selection.generated_files(folder) != files:
                raise ValueError('fixed Aeneas output changed in ' + variant)
            rust = original if variant == 'original' else local_key(original)
            verify_mapping(ir, folder, rust, target, cfg)
            hashes[variant] = hashlib.sha256(rust).hexdigest()
            if raw['rust'] != hashes[variant]:
                raise ValueError('capture differs from the expected exact Rust in ' + variant)
        for name in native.CASES:
            row = receipt['cases'][name]
            log = native_dir/name/'test.log'
            tests = [call for call in receipt['commands'] if Path(call['log']).parts[-2:] == (name, 'test.log')]
            if (row['rust'] != hashes['original' if name == 'restored' else name]
                    or row['exit_code'] != (101 if name == 'local-key' else 0) or len(tests) != 1
                    or tests[0]['exit_code'] != row['exit_code'] or tests[0]['log_sha256'] != selection.digest(log)):
                raise ValueError('work capture and native assertion disagree in ' + name)
            native.check_output(log.read_text(), name)
        compare_outputs(output/'original', output/'local-key')
        audit['complete'] = True
    finally:
        (output/'result.json').write_text(json.dumps(audit, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in (*VARIANTS, 'native', 'tools', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    replay({'original': args.original.resolve(strict=True), 'local-key': args.local_key.resolve(strict=True)},
           args.native.resolve(strict=True), args.tools.resolve(strict=True), args.output.resolve())
