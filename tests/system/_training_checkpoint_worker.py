"""Guest workload installed by the original SDK in the declared capture scope."""
import json
import os
from pathlib import Path
import re
import secrets
import sys
import time


def identity():
    # comm may contain spaces or parentheses. Field 22 follows the final ')'.
    stat = Path('/proc/self/stat').read_text().rsplit(')', 1)[1].split()
    return {'pid': os.getpid(), 'start_ticks': int(stat[19])}


def publish(path, value):
    temporary = path.with_suffix('.new')
    temporary.write_text(json.dumps(value), encoding='ascii')
    temporary.replace(path)


def run(root, workset_mib):
    # Touch every page before the first observation so budget trials actually
    # have resident mutable memory. Keep it owned by this workload until exit.
    workset = bytearray(workset_mib * 1024 * 1024)
    for page in range(0, len(workset), 4096):
        workset[page] = 1
    nonce = secrets.token_hex(32)
    counter = 12
    request = root / 'request'
    response = root / 'reply'
    with (root / 'cursor').open('rb', buffering=0) as cursor:
        cursor.seek(counter)
        publish(root / 'ready', identity())
        while True:
            try:
                data = json.loads(request.read_text(encoding='ascii'))
            except FileNotFoundError:
                time.sleep(0.02)
                continue
            token, delta = data
            if (type(token) is not str or re.fullmatch('[0-9a-f]{32}', token) is None
                    or type(delta) is not int or not 0 <= delta <= 8):
                raise ValueError('invalid workload request')
            request.unlink()
            counter += delta
            offset = cursor.seek(delta, os.SEEK_CUR)
            if workset:
                workset[0] = counter % 256
            publish(response, dict(identity(), token=token, counter=counter, offset=offset, nonce=nonce))


if __name__ == '__main__':
    run(Path(sys.argv[1]), int(sys.argv[2]))
