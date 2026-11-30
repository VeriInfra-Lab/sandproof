"""Keep the extraction's discriminant definitions and qualify colliding instance names."""
from pathlib import Path
import re

from guard_input import HERE, ROOT

RAW = Path('verification/aeneas/capture-handoff/caller')
PREFIX = 'CaptureCallerRust.sandbox_controller_core.'
ATTRIBUTE = b'@[discriminant isize]\n'
COMPARE_INPUT = 'a2f7ae7deb0a236e58d4fa9cbca446523ff90c52'


def install(files, history):
    from subprocess import check_output
    manifest = Path('verification/capture-caller-inputs.sha256')
    data = check_output(['git', 'show', COMPARE_INPUT+':'+str(manifest)], cwd=ROOT)
    if (ROOT/manifest).read_bytes() != data:
        raise ValueError('the original capture input inventory changed')
    rows = {n: h for h,n in (line.split('  ', 1) for line in data.decode().splitlines())}
    for n in ('controller-core/src/capture/continuation.rs','controller-core/src/model.rs','controller-core/src/ids.rs'):
        history.sources.checked(ROOT/n, rows[n])
    for name in ('CaptureCaller/Types.lean','CaptureCaller/FunsExternal.lean','CaptureCaller/Funs.lean','translation.json'):
        content = history.sources.checked(ROOT/RAW/name, rows[str(RAW/name)])
        if name.endswith('.lean'):
            files[name] = content
    types = 'CaptureCaller/Types.lean'
    data = files[types]
    names = (HERE/'caller-enums.txt').read_text().splitlines()
    matches = {m[1].decode():m.start() for m in re.finditer(re.escape(ATTRIBUTE) + rb'inductive ([\w.]+) ', data)}
    if len(set(names)) != len(names) or not set(names) <= matches.keys():
        raise ValueError('different captured enum declarations')
    edits = [dict(offset=matches[n],before=ATTRIBUTE.decode(),after='') for n in names]
    files[types] = history.views.apply_isolation(data,dict(edits=sorted(edits,key=lambda e:e['offset']),
                                      isolated_sha256='16fd15677aff9e06bdff31070d9f05c6e94a681390a9dd3edc65989ef7126ad9'))
    enum_types = ',\n    '.join('``'+PREFIX+n for n in names)
    stub = (HERE/'enum-instances.lean.txt').read_text()
    files['RecoveredReceiptEnums.lean'] = stub.replace('ENUM_NAMES',enum_types).encode()
    external = 'CaptureCaller/FunsExternal.lean'
    line = b'import CaptureCaller.Types\n'
    if files[external].count(line) != 1:
        raise ValueError('expected the original capture type import')
    files[external] = files[external].replace(line,b'import RecoveredReceiptEnums\n')
