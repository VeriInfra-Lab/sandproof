"""Run the recovered-question formal slice from the registered parent transaction."""
import json
from pathlib import Path
import sys

from unload_audit_driver import ROOT, command, load

HERE = Path(__file__).resolve().parent


def check(output, result, captures, env, native_folder, native_receipt, tools, packages, mcp):
    native = load(HERE/'native.py')
    if json.loads((native_folder/'result.json').read_bytes()) != native_receipt:
        raise ValueError('the archived native result differs from the parent receipt')
    rows = native.read_native(native_receipt, native_folder, include_accessor=True)
    command(result, env, ROOT, captures, 'recovered-work-tests', [sys.executable, HERE/'test_inputs.py'])
    binding = output/'continued-record-binding-original'
    common = ['--binding-original', binding, '--packages', packages, '--lean-mcp', mcp]

    def record(case, variant):
        folder = output/case
        data = json.loads((folder/'physical/checked.json').read_bytes())
        if data.get('variant') != variant:
            raise ValueError('unmatched recovered-question formal variant: ' + case)
        result['commands'].extend(data['commands'])
        result['cases'][case] = dict(data['actual'], complete=True)

    case = 'recovered-work-plan'
    command(result, env, ROOT, captures, case, [sys.executable, HERE/'check_plan.py', *common, '--output', output/case])
    record(case, 'original')
    for variant in ('original', 'swap-receipt-bindings'):
        case = 'recovered-work-constructor-' + variant
        folder = output/case
        args = ['--accessor-original', env['SANDPROOF_SOURCE_END_ACCESSOR_ORIGINAL'],
                '--accessor-project', Path(env['SANDPROOF_SOURCE_END_ACCESSOR_PROJECTS'])/(variant + '-project')]
        if variant != 'original':
            args.extend(['--accessor-wrong', env['SANDPROOF_SOURCE_END_ACCESSOR_SWAPPED']])
        command(result, env, ROOT, captures, case, [sys.executable, HERE/'check_constructor.py', *common,
                '--variant', variant, '--output', folder, *args])
        receipt = json.loads((folder/'result.json').read_bytes())
        if (receipt.get('complete') is not True or receipt.get('variant') != variant
                or receipt['constructor'] != rows[variant]['constructor']):
            raise ValueError('native and extracted constructors differ in ' + variant)
        record(case, variant)
    pair = output/'recovered-work-captures'
    pair.mkdir(mode=0o700)
    for variant in ('original', 'local-key'):
        folder = pair/variant
        command(result, env, ROOT, captures, 'recovered-work-capture-' + variant,
                [sys.executable, HERE/'capture_work.py', '--variant', variant, '--tools', tools, '--output', folder])
        captured = json.loads((folder/'result.json').read_bytes())
        if captured.get('complete') is not True or captured['rust'] != rows[variant]['rust']:
            raise ValueError('missing the work caller for ' + variant)
        result['commands'].extend(captured['commands'])
    command(result, env, ROOT, captures, 'recovered-work-replay', [sys.executable, HERE/'replay_pair.py',
            '--original', pair/'original', '--local-key', pair/'local-key', '--tools', tools,
            '--native', native_folder, '--output', pair/'replay'])
    replay = json.loads((pair/'replay/result.json').read_bytes())
    if replay.get('complete') is not True:
        raise ValueError('incomplete fixed-tool replay of both work callers')
    result['commands'].extend(replay['commands'])
