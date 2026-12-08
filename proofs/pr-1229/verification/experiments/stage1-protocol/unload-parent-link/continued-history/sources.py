"""Check the archived source-origin and continuation views against their Rust inputs."""
import hashlib
import json
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
STAGE = HERE.parents[1]
ROOT = STAGE.parents[2]
ORIGIN = STAGE/'source-origin'
READER = STAGE/'unload-continued-observation'
ORIGIN_INVENTORY = '1f0f1b7efa4c5b415e54ad9e87f3d0628c3e61aa'
READER_INVENTORY = '3bb50958d9b9b8693b4ce03e3f10af5212b3099a'
CONTINUATION = 'controller-service/src/controller/lifecycle_inbox/source_work/full/continuation.rs'
READY = b'def controller.lifecycle_inbox.source_work.full.continuation.ready_records\n'


def frozen(path, revision):
    original = subprocess.check_output(['git', 'show', revision + ':' + str(path.relative_to(ROOT))], cwd=ROOT)
    if path.read_bytes() != original:
        raise ValueError('changed capture inventory: ' + path.name)
    return json.loads(original)


def checked(path, digest):
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError('changed captured input: ' + str(path))
    return data


def ready_body(data):
    if data.count(READY) != 1:
        raise ValueError('expected one original ready_records')
    body, separator, _ = data.split(READY)[1].partition(b'\n/--')
    if not separator:
        raise ValueError('missing declaration following ready_records')
    return body


def check_reader(raw, installed):
    if ready_body(raw) != ready_body(installed):
        raise ValueError('installed ready_records differs from the generated body')


def origin_files():
    inventory = frozen(ORIGIN/'inventory.json', ORIGIN_INVENTORY)
    for name, digest in inventory['inputs'].items():
        checked(ROOT/name, digest)
    generated = inventory['generated']['correct']
    if generated != inventory['current_source_formal']['cases']['correct']['generated']:
        raise ValueError('source-origin formal record differs from its captured method')
    files = {}
    for name in inventory['files']['correct']:
        path = ROOT/name
        module = name if name.startswith('SandboxModel/') else '/'.join(path.parts[-2:])
        if path.parent.name == 'SandproofSourceOrigin' and path.name in generated:
            digest = generated[path.name]
        elif path.parent.name in ('SourceOrigin', 'SandproofSourceOrigin'):
            path = ORIGIN/(path.name + '.in')
            digest = inventory['templates'][str(path.relative_to(ROOT))]
        else:
            digest = inventory['providers'][name]
        files[module] = checked(path, digest)
    return files


def reader_files():
    inventory = frozen(READER/'sources.json', READER_INVENTORY)
    profile = frozen(READER/'capture-profile.json', READER_INVENTORY)
    checked(ROOT/CONTINUATION, profile['final_capture']['source_sha256'][CONTINUATION])
    raw = {name: checked(READER/'extraction'/name, digest) for name, digest in profile['original_lean'].items()}
    files = {}
    for module, entry in inventory['modules'].items():
        path = READER/entry['package'] if 'package' in entry else ROOT/entry['repository']
        files[module.replace('.', '/') + '.lean'] = checked(path, entry['sha256'])
    check_reader(raw['Funs.lean'], files['SandproofUnloadContinuedReady/Funs.lean'])
    return files
