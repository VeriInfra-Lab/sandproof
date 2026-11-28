"""Check the Cargo event for the controller test binary executed in this checkout."""
import json
from pathlib import Path
import sys


def check_build(log, source, target):
    builds = []
    with log.open() as stream:
        for line in stream:
            if line.startswith('{"reason":'):
                event = json.loads(line)
                if (event['reason'] == 'compiler-artifact'
                        and event['target']['name'] == 'sandproof_controller_service'
                        and event['profile']['test']):
                    builds.append(event)
    if len(builds) != 1:
        raise ValueError('expected one controller test compiler artifact')
    build = builds[0]
    if build['fresh'] is not False:
        raise ValueError('Cargo reused the controller test binary')
    crate = source / 'controller-service'
    if (Path(build['manifest_path']) != crate / 'Cargo.toml'
            or Path(build['target']['src_path']) != crate / 'src/lib.rs'):
        raise ValueError('controller test artifact belongs to a different checkout')
    binary = Path(build['executable']).resolve(strict=True)
    if not binary.is_file() or not binary.is_relative_to(target.resolve(strict=True)):
        raise ValueError('controller test binary is outside this run\'s target directory')


if __name__ == '__main__':
    check_build(Path(sys.argv[1]), Path.cwd(), Path(sys.argv[2]))
