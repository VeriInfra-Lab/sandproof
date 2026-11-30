"""Use the repository's original twenty-root capture and attest both binary outputs."""
import argparse
import json
import os
from pathlib import Path
import sys
import subprocess
import tarfile

from guard_input import HERE, ROOT
import caller_view
sys.path.insert(0, str(HERE.parent/'continued-work-question'))
from capture_work import selection


def capture(output, tools):
    selection.fixed_tools(tools)
    output.mkdir(mode=0o700)
    run = output/'caller'
    env = dict(os.environ, SANDPROOF_PROOF_TOOL_ROOT=str(tools.parent), SANDPROOF_CAPTURE_OUTPUT=str(run),
               CARGO_BUILD_JOBS='2', CARGO_INCREMENTAL='0', CARGO_NET_OFFLINE='true',
               CARGO_TARGET_DIR=str(output/'target'))
    env.pop('RUSTFLAGS', None)
    env.pop('CARGO_ENCODED_RUSTFLAGS', None)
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
        data = json.loads(ir.read_bytes())
        if data['has_errors']:
            raise ValueError('Charon reported an incomplete caller')
        for filename in ('controller-core/src/capture/continuation.rs','controller-core/src/model.rs','controller-core/src/ids.rs'):
            f, = [item for item in data['translated']['files'] if item and item['name'].get('Local') == filename]
            archived = (source/filename).read_bytes()
            if archived != (ROOT/filename).read_bytes() or (f['contents'] is not None and f['contents'].encode() != archived):
                raise ValueError('different embedded core input: ' + filename)
        for name in ('CaptureCaller/Types.lean','CaptureCaller/Funs.lean','translation.json'):
            if (run/'lean'/name).read_bytes() != (ROOT/caller_view.RAW/name).read_bytes():
                raise ValueError('current caller and frozen generator differ: ' + name)
        if selection.digest(archive) != result['archive']:
            raise ValueError('the capture source archive changed')
        result['generated'] = selection.generated_files(run/'lean')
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
