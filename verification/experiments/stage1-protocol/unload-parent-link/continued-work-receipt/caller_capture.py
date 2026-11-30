"""Use the repository's original twenty-root capture and bind its LLBC and all Aeneas outputs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys
import subprocess
import tarfile

from guard_input import HERE, ROOT
import current_caller
sys.path.insert(0, str(HERE.parent/'continued-work-question'))
from capture_work import selection


def environment(output, tools):
    env = dict(os.environ, SANDPROOF_PROOF_TOOL_ROOT=str(tools.parent),
               SANDPROOF_CAPTURE_OUTPUT=str(output/'caller'), CARGO_BUILD_JOBS='2',
               CARGO_INCREMENTAL='0', CARGO_NET_OFFLINE='true', CARGO_TARGET_DIR=str(output/'target'))
    # V4's optional staged receipt has its own admission and frontend options.
    for name in ('RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'SANDPROOF_PAUSE_RECEIPT_CORRECT_CAPTURE'):
        env.pop(name, None)
    return env


def capture(output, tools):
    selection.fixed_tools(tools)
    output.mkdir(mode=0o700)
    run = output/'caller'
    env = environment(output, tools)
    if tools.name != 'aeneas':
        raise ValueError('the original capture script requires <proof tools>/aeneas')
    revision = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    result = dict(complete=False, source=revision, commands=[])
    try:
        archive, source = output/'source.tar', output/'source'
        subprocess.run(['git', 'archive', '--format=tar', '-o', archive, revision], cwd=ROOT, check=True)
        source.mkdir()
        with tarfile.open(archive) as bundle:
            bundle.extractall(source, filter='data')
        result['archive'] = selection.digest(archive)
        selection.command(result, env, source, output, 'capture-caller',
                          ['bash','verification/experiments/capture-handoff/regenerate.sh','caller'])
        ir = run/'capture_handoff.llbc'
        result['ir'] = selection.digest(ir)
        captured, _ = current_caller.verify(output, result)
        result['generated'] = {name: hashlib.sha256(data).hexdigest() for name, data in captured.items()}
        result['complete'] = True
    finally:
        (output/'result.json').write_text(json.dumps(result,indent=2)+'\n')
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('output','tools'):
        parser.add_argument('--'+name,type=Path,required=True)
    args = parser.parse_args()
    os.umask(0o077)
    capture(args.output.resolve(),args.tools.resolve(strict=True))
