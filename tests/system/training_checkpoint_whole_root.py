"""Whole-root workload and cold Fork verification for the checkpoint product trial."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import argparse
import hashlib
from http import HTTPStatus
import importlib.metadata
import json
from pathlib import Path
import re
import shlex
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from _hot_fanout_config import WHOLE_ROOT_DEFAULTS_REVISIONS, WHOLE_ROOT_SDK_DEFAULTS, WHOLE_ROOT_TEMPLATE_ID
from _gate_a_saved_b import match_saved_b, prove_new_carrier, verify_files, workload_witness
from _training_checkpoint_routes import original_running, path_id
from lifecycle_unload_runtime import original_json, original_process, remaining
from lifecycle_unload_scenario import PREFIX
from training_checkpoint_gate_b import (
    PREPARE_FAILURE, FaultWitness, prove_restore_route, replay, submit, verify_failed_session_restore,
)
from tools.system_acceptance import private_path, unique_keys, write_once
from training_checkpoint_saved_b_verify import verify_sql

SDK_COMMIT = 'ccaf9fc0ffe6ac39c7ec786af7608ab1de19467b'
WHOLE_ROOT_SCOPE = 'training-whole-root-v1'
LEGACY_SCOPES = {'workspace', 'training-workspace', 'training-workspace-v1'}
PACKAGE_HOME = '/opt/sandproof-acceptance/apt'
MARKER = '/etc/sandproof-whole-root-acceptance'
PROBE = '/tmp/sandproof-whole-root-sdk'
HOME_MARKER = '.sandproof-whole-root-acceptance'
TIMEOUT = 20


def require(condition, message):
    if not condition:
        raise ValueError(message)


def package_plan(value):
    """Each install uses the declared local Debian payloads and nothing else."""
    require(type(value) is dict and set(value) == {'jq', 'tree'}, 'exact jq/tree package groups required')
    names = set()
    for target, rows in value.items():
        require(type(rows) is list and 1 <= len(rows) <= 32, 'finite offline package group required')
        count = 0
        for row in rows:
            require(type(row) is dict and set(row) == {'package', 'version', 'file', 'sha256'}
                    and re.fullmatch(r'[a-z0-9][a-z0-9+.-]{0,90}', row['package'])
                    and re.fullmatch(r'[0-9A-Za-z.+:~_-]{1,128}', row['version'])
                    and re.fullmatch(r'[0-9A-Za-z_.+%~-]{1,180}\.deb', row['file'])
                    and re.fullmatch(r'[0-9a-f]{64}', row['sha256'])
                    and row['file'] not in names, 'invalid or duplicate offline package artifact')
            names.add(row['file'])
            count += row['package'] == target
        require(count == 1, 'target package must have one fixed version')
    return value


def read_package_assets(manifest, pin, source):
    with private_path(manifest).open('rb') as stream:
        raw = stream.read(65537)
    require(0 < len(raw) <= 65536 and hashlib.sha256(raw).hexdigest()==pin,
            'independently pinned offline package manifest differs')
    plan = package_plan(json.loads(raw,object_pairs_hook=unique_keys))
    source = private_path(source, directory=True)
    require({path.name for path in source.iterdir()} == {row['file'] for rows in plan.values() for row in rows},
            'offline package inventory differs')
    for rows in plan.values():
        for row in rows:
            with private_path(source/row['file']).open('rb') as stream:
                require(hashlib.file_digest(stream, 'sha256').hexdigest() == row['sha256'],
                        'offline package digest differs')
    return plan


def run_command(sandbox, command, *, root=False, timeout=TIMEOUT):
    kwargs = {'user': 'root'} if root else {}
    result = sandbox.commands.run(command, timeout=timeout, request_timeout=timeout, **kwargs)
    require(result.exit_code == 0, 'original SDK command failed')
    return result.stdout.strip()


def connect(client, ident):
    from e2b import Sandbox
    from sdk_server_smoke import options

    sdk = importlib.metadata.distribution('e2b')
    require(sdk.version == '2.51.0'
            and json.loads(sdk.read_text('direct_url.json'))['vcs_info']['commit_id'] == SDK_COMMIT,
            'fixed original SDK required')
    sandbox = Sandbox.connect(ident, **options(client.owner_key, client.base_url, client.base_url))
    require(sandbox.sandbox_id == ident, 'SDK connected a different execution')
    return sandbox


def connect_error_facts(error):
    """Keep only approved HTTP error facts from the stock SDK exception."""
    value = getattr(error, 'status_code', None)
    if not (type(value) is int or isinstance(value, HTTPStatus)) or not 400 <= value <= 599:
        return {}
    try:
        status = HTTPStatus(value)
    except ValueError:
        return {}
    facts = dict(http_status=status.value)
    if error.args == (f'{status.value}: {status.phrase}',):
        facts['public_message'] = status.phrase
    return facts


def install(sandbox, plan, target):
    rows = package_plan(plan)[target]
    checks = []
    packages = []
    for row in rows:
        path = f"{PACKAGE_HOME}/{row['file']}"
        path_arg = shlex.quote(path)
        packages.append(path_arg)
        digest_line = shlex.quote(f"{row['sha256']}  {path}")
        checks.extend((f"printf '%s\\n' {digest_line} | sha256sum -c -",
                       f"test \"$(dpkg-deb -f {path_arg} Package)\" = {shlex.quote(row['package'])}",
                       f"test \"$(dpkg-deb -f {path_arg} Version)\" = {shlex.quote(row['version'])}"))
    args = ' '.join(packages)
    # apt must acquire the local files even with no package repositories. Offer
    # only its local methods and a clean lists directory for this invocation.
    local_apt = [
        'apt_local=$(mktemp -d /tmp/sandproof-apt.XXXXXXXX)',
        """trap 'rm -rf -- "$apt_local"' EXIT""",
        'chmod 0755 "$apt_local"',
        'mkdir -m 0755 -- "$apt_local/methods" "$apt_local/lists" "$apt_local/sources"',
        'touch -- "$apt_local/sources.list"',
        'for method in file copy store; do '
        'ln -s -- "/usr/lib/apt/methods/$method" "$apt_local/methods/$method"; done',
    ]
    apt = ('DEBIAN_FRONTEND=noninteractive apt-get -y --no-install-recommends '
           '-o Dir::Etc::sourcelist="$apt_local/sources.list" -o Dir::Etc::sourceparts="$apt_local/sources" '
           '-o Dir::State::lists="$apt_local/lists" -o Dir::Bin::Methods="$apt_local/methods" install ')
    run_command(sandbox, 'set -eu; ' + '; '.join(checks + local_apt + [apt+args]),
                root=True, timeout=120)


def system_view(sandbox, plan, *, tree, marker):
    """The default SDK command and file APIs must observe the same root."""
    version_format = shlex.quote("${Version}")
    marker_arg = shlex.quote(marker)
    jq = next(row['version'] for row in plan['jq'] if row['package']=='jq')
    checks = [
        'test "$(id -u)" -ne 0',
        'test -x /usr/bin/jq',
        """test "$(printf '%s\\n' '{"n":12}' | /usr/bin/jq -r .n)" = 12""",
        f"test \"$(dpkg-query -W -f {version_format} jq)\" = {shlex.quote(jq)}",
        f'test "$(cat {MARKER})" = {marker_arg}',
        f'test "$(stat -c %a {MARKER})" = 644',
        f'test -L {MARKER}.link && test "$(readlink {MARKER}.link)" = {MARKER}',
    ]
    if tree:
        version = next(row['version'] for row in plan['tree'] if row['package']=='tree')
        checks.extend(('/usr/bin/tree --version',
                       f"test \"$(dpkg-query -W -f {version_format} tree)\" = {shlex.quote(version)}"))
    else:
        checks.extend(('test ! -e /usr/bin/tree', 'if dpkg-query -s tree >/dev/null 2>&1; then exit 1; fi'))
    stdout = run_command(sandbox, 'set -eu; ' + '; '.join(checks))
    require(sandbox.files.read(MARKER, request_timeout=TIMEOUT) == marker
            and sandbox.files.read(MARKER+'.link', request_timeout=TIMEOUT) == marker,
            'default SDK file view differs from the default command root')
    sandbox.files.write(PROBE, 'from-files', request_timeout=TIMEOUT)
    run_command(sandbox, f'test "$(cat {PROBE})" = from-files && printf from-command > {PROBE}')
    require(sandbox.files.read(PROBE, request_timeout=TIMEOUT) == 'from-command',
            'default file API did not read original command write')
    run_command(sandbox, f'rm -- {PROBE}')
    return dict(jq_version=jq, tree_installed=tree, marker=marker, default_uid_nonzero=True,
                mode='0644', sdk_read_write_agreed=True)


def set_marker(sandbox, value, *, initial=False):
    command = f"umask 022; printf %s {shlex.quote(value)} > {MARKER}.new; mv -- {MARKER}.new {MARKER}"
    if initial:
        command += f'; ln -s -- {MARKER} {MARKER}.link'
    run_command(sandbox, 'set -eu; '+command, root=True)


SDK_DEFAULTS_COMMAND = 'set -eu; id -u; id -un; pwd'


def parse_sdk_defaults(fields):
    require(len(fields) == 3 and fields[0].isdigit() and int(fields[0]) > 0
            and fields[1:] == [WHOLE_ROOT_SDK_DEFAULTS['user'], WHOLE_ROOT_SDK_DEFAULTS['workdir']],
            'stock SDK default user or working directory differs from the sealed whole-root descriptor')
    return dict(uid=int(fields[0]), user=fields[1], workdir=fields[2])


def sdk_defaults(sandbox):
    return parse_sdk_defaults(run_command(sandbox, SDK_DEFAULTS_COMMAND).splitlines())


def guest_space(sandbox, phase):
    """Use the default SDK account to observe this guest's visible merged root."""
    fields = run_command(sandbox, "stat -f -c '%T %S %b %f %a %c %d' -- /").split()
    require(len(fields) == 7 and fields[0] == 'overlayfs'
            and all(re.fullmatch(r'[0-9]{1,20}', field) for field in fields[1:]),
            'expected bounded statfs output from the whole-root overlay')
    fragment, total, free, available, inodes, free_inodes = map(int, fields[1:])
    require(fragment > 0 and 0 <= available <= free <= total and 0 <= free_inodes <= inodes,
            'whole-root overlay returned inconsistent statfs counters')
    return dict(phase=phase, mount_scope='sdk-visible-root', mountpoint='/', filesystem=fields[0],
                fragment_bytes=fragment, total_bytes=total * fragment, free_bytes=free * fragment,
                available_bytes=available * fragment, total_inodes=inodes, free_inodes=free_inodes)


def separate_sdk_writes(sandboxes, home_content):
    """Every branch writes, reads its own content, and checks all peer paths."""
    home = WHOLE_ROOT_SDK_DEFAULTS['workdir']
    paths = [f'{HOME_MARKER}.branch-{ordinal}' for ordinal in range(len(sandboxes))]
    values = [f'{home_content}:{ordinal}' for ordinal in range(len(sandboxes))]
    for sandbox, path, value in zip(sandboxes, paths, values, strict=True):
        absolute = home + '/' + path
        require(not sandbox.files.exists(absolute, request_timeout=TIMEOUT), 'branch probe exists before its write')
        sandbox.files.write(absolute, value, request_timeout=TIMEOUT)
        require(run_command(sandbox, f'cat -- {path}') == value, 'SDK command could not read its own SDK file write')
        run_command(sandbox, f'printf %s {shlex.quote(value + ":command")} > {path}')
        require(sandbox.files.read(absolute, request_timeout=TIMEOUT) == value + ':command',
                'SDK Files could not read its own command write')
    witnesses = []
    for ordinal, sandbox in enumerate(sandboxes):
        missing = [other for other in range(len(paths)) if other != ordinal
                   and not sandbox.files.exists(home + '/' + paths[other], request_timeout=TIMEOUT)]
        require(len(missing) == len(paths) - 1, 'ordinary SDK write appeared in a sibling root')
        content = sandbox.files.read(home + '/' + paths[ordinal], request_timeout=TIMEOUT)
        require(content == values[ordinal] + ':command', 'an isolated SDK file changed after peer writes')
        witnesses.append(dict(ordinal=ordinal, path=home + '/' + paths[ordinal],
                              final_sha256=hashlib.sha256(content.encode()).hexdigest(),
                              peer_ordinals_absent=missing))
    return witnesses


def uses_sdk_defaults(template_revision):
    return template_revision in {f'{WHOLE_ROOT_TEMPLATE_ID}-{revision}' for revision in WHOLE_ROOT_DEFAULTS_REVISIONS}


def check_initial_root(sandbox, checks, *, require_defaults=False):
    """Report which default-user baseline check failed without echoing SDK output."""
    def probe(step, command):
        receipt = dict(step=step)
        checks.append(receipt)
        try:
            result = sandbox.commands.run(command, timeout=TIMEOUT, request_timeout=TIMEOUT)
        except Exception as error:
            exit_code = getattr(error, 'exit_code', None)
            receipt.update(exit_code=exit_code if type(exit_code) is int else None,
                           error=type(error).__name__)
            raise ValueError(f'initial whole-root SDK {step} failed') from None
        receipt['exit_code'] = result.exit_code
        require(result.exit_code == 0, f'initial whole-root SDK {step} failed (exit={result.exit_code})')
        return result.stdout.strip()

    command = SDK_DEFAULTS_COMMAND if require_defaults else 'id -u'
    fields = probe('default-user', command).splitlines()
    uid = fields[0] if fields else ''
    require(re.fullmatch(r'[0-9]{1,10}', uid) is not None, 'invalid initial whole-root SDK uid')
    identity = checks[-1]
    identity['uid'] = int(uid)
    require(identity['uid'] > 0, 'initial whole-root SDK default-user is root (uid=0)')
    defaults = parse_sdk_defaults(fields) if require_defaults else None
    if defaults is not None:
        identity.update(defaults)
    for package in ('jq', 'tree'):
        # 3: binary present. 4: dpkg record present. 5: unexpected dpkg failure.
        probe(f'{package}-absent', f'test ! -e /usr/bin/{package} || exit 3; '
              f'dpkg-query -s {package} >/dev/null 2>&1; '
              'case "$?" in 1) exit 0;; 0) exit 4;; *) exit 5;; esac')
    return defaults


def home_view(sandbox, content):
    """Read the same ordinary-user home bytes through both SDK interfaces."""
    path = WHOLE_ROOT_SDK_DEFAULTS['workdir'] + '/' + HOME_MARKER
    require(run_command(sandbox, f'cat -- {HOME_MARKER}') == content
            and sandbox.files.read(path, request_timeout=TIMEOUT) == content,
            'saved home content differs between the default command and Files')
    return path


def prepare_b(sandbox, plan, workload, initial_checks, *, require_defaults=False, home_content=None):
    defaults = check_initial_root(sandbox, initial_checks, require_defaults=require_defaults)
    install(sandbox, plan, 'jq')
    set_marker(sandbox, 'twelve', initial=True)
    result = dict(worker=workload_witness(workload.observe(sandbox),12),
                  system=system_view(sandbox, plan, tree=False, marker='twelve'))
    if defaults is not None:
        result['sdk_defaults'] = defaults
    if home_content is not None:
        require(defaults is not None and re.fullmatch(r'(v6|v7|fork4|gate-c|abc-[abc])-[a-f0-9]{32}', home_content),
                'matrix home witness requires a distinct ordinary-user payload')
        path = WHOLE_ROOT_SDK_DEFAULTS['workdir'] + '/' + HOME_MARKER
        require(not sandbox.files.exists(path, request_timeout=TIMEOUT), 'home witness already exists')
        sandbox.files.write(path, home_content, request_timeout=TIMEOUT)
        home_view(sandbox, home_content)
        result['home_content'] = home_content
    return result


def prepare_c(sandbox, plan, workload, b):
    install(sandbox, plan, 'tree')
    set_marker(sandbox, 'twenty')
    worker = workload.advance_to_c(sandbox)
    require(worker['counter']==worker['offset']==20 and worker['file']=='twenty'
            and all(worker[k]==b['worker'][k] for k in ('pid','start_ticks','nonce')),
            'C did not advance the original worker')
    return dict(worker=worker, system=system_view(sandbox, plan, tree=True, marker='twenty'))


def preserved_c(sandbox, plan, workload, c):
    worker = workload.observe(sandbox, 1)
    require(worker['counter']==worker['offset']==21 and worker['file']=='twenty'
            and all(worker[k]==c['worker'][k] for k in ('pid','start_ticks','nonce')),
            'failed Restore did not keep the original C')
    return dict(worker=worker, system=system_view(sandbox, plan, tree=True, marker='twenty'))


def restored_b(sandbox, plan, workload, before_save, *, require_defaults=False):
    defaults = sdk_defaults(sandbox) if require_defaults else None
    system = system_view(sandbox, plan, tree=False, marker='twelve')
    before = workload_witness(workload.observe(sandbox), 12)
    require(all(before[field]==before_save[field] for field in ('pid','nonce')),
            'original B worker PID or memory differs before advancing')
    after = workload_witness(workload.observe(sandbox, 1), 13)
    require(all(after[field]==before[field] for field in ('pid','nonce','start_ticks')),
            'original B worker identity or memory changed while advancing')
    result = dict(before=before, after=after, system=system)
    if defaults is not None:
        result['sdk_defaults'] = defaults
    return result


def verify_cold_branches(client, view, bundle, plan, workload, output, *, carrier, whole_root_scope,
                         count=2, home_content=None, normal_fork4=False):
    """Run once after product Ready and native evidence on the exact carrier."""
    require(whole_root_scope==WHOLE_ROOT_SCOPE
            and bundle['adoption']['plan']['scope']==whole_root_scope,
            'product-registered whole-root scope required')
    require(not original_process(bundle['source']['physical']['source']), 'original B parent VMM still running')
    outcome = view['outcome']
    require(outcome['state']=='ready' and outcome['completion']['kind']=='forked', 'public Fork is not Ready')
    branches = [item['execution'] for item in outcome['completion']['branches']]
    require(count in (1, 2, 4) and len(branches)==count and all(x['target']['kind']=='branch'
            and x['session']!=bundle['source']['execution']['session'] for x in branches),
            'exact ordered branches on a different session required')
    for branch in branches:
        prove_new_carrier(carrier, bundle, view, branch, slots=2)
    ids = [branch['target']['branch'] for branch in branches]
    require(len(set(ids))==count, 'duplicate public branch')
    sandboxes = tuple(connect(client, ident) for ident in ids)
    first, *siblings = sandboxes
    require(not normal_fork4 or home_content is not None, 'ordinary four-route scenario requires the saved home witness')
    if normal_fork4:
        # Material is imported and all branches are Ready, before any SDK progress or write.
        for ordinal, sandbox in enumerate(sandboxes):
            write_once(output/f'branch-{ordinal}-root-space.json', guest_space(sandbox, 'ready-before-sdk-writes'))
    for ordinal, sandbox in enumerate(sandboxes):
        witness = restored_b(sandbox, plan, workload, bundle['source']['sdk'],
                             require_defaults=(home_content is not None or
                                               uses_sdk_defaults(bundle['adoption']['plan']['template_revision'])))
        if normal_fork4:
            require(witness['sdk_defaults']['uid'] == 1000, 'stock SDK did not use the sealed Ubuntu uid')
        if home_content is not None:
            witness['home_path'] = home_view(sandbox, home_content)
            witness['home_content'] = home_content
        write_once(output/f'branch-{ordinal}.json', witness)
    run_command(first, f'mv -- {MARKER} {MARKER}.moved; rm -- {MARKER}.link', root=True)
    require(not first.files.exists(MARKER,request_timeout=TIMEOUT)
            and not first.files.exists(MARKER+'.link',request_timeout=TIMEOUT)
            and first.files.read(MARKER+'.moved',request_timeout=TIMEOUT)=='twelve',
            'mutating branch did not observe its own rename and unlink')
    if home_content is not None:
        path = WHOLE_ROOT_SDK_DEFAULTS['workdir'] + '/' + HOME_MARKER
        run_command(first, f'mv -- {HOME_MARKER} {HOME_MARKER}.moved')
        require(not first.files.exists(path, request_timeout=TIMEOUT)
                and first.files.read(path+'.moved', request_timeout=TIMEOUT) == home_content,
                'ordinary-user rename did not affect the first branch home')
    readbacks = []
    for sibling in siblings:
        readback = system_view(sibling,plan,tree=False,marker='twelve')
        require(not sibling.files.exists(MARKER+'.moved',request_timeout=TIMEOUT),
                'rename leaked across the sibling roots')
        if home_content is not None:
            path = home_view(sibling, home_content)
            require(not sibling.files.exists(path+'.moved', request_timeout=TIMEOUT),
                    'ordinary-user rename leaked across sibling homes')
            readback['home_content'] = home_content
        readbacks.append(readback)
    sdk_writes = separate_sdk_writes(sandboxes, home_content) if normal_fork4 and count == 4 else None
    saved = bundle['save']['result']['outcome']['completion']['checkpoint']
    require(client.read_json('GET', PREFIX+'/checkpoints/'+path_id(saved['checkpoint']),
                             key=client.owner_key)==saved, 'branch mutation changed the public B')
    verify_files(bundle, Path(bundle['adoption']['protected_path']), original=True)
    evidence = dict(operation=view['operation'], branches=ids,
                    saved_manifest_sha256=bundle['adoption']['manifest_sha256'])
    if sdk_writes is not None:
        evidence['sdk_writes'] = sdk_writes
    if count == 2:
        evidence['sibling'] = readbacks[0]
    else:
        evidence['siblings'] = readbacks
    write_once(output/'isolation.json', evidence)
    return sandboxes


def close_cold_branches(client, workload, view, sandboxes, output):
    """Close only the exact branches returned by this Fork, then read revocation."""
    from e2b.exceptions import SandboxNotFoundException
    import httpx

    executions = [item['execution'] for item in view['outcome']['completion']['branches']]
    require(len(executions)==len(sandboxes) and len(sandboxes) in (1, 2, 4),
            'exact cold Fork branch set required')
    for ordinal, (execution, sandbox) in enumerate(zip(executions, sandboxes, strict=True)):
        ident = execution['target']['branch']
        require(sandbox.sandbox_id==ident, 'refusing Close for a different SDK execution')
        intent = dict(operation=view['operation'], branch=ident)
        write_once(output/f'close-{ordinal}-intent.json', intent)
        require(sandbox.kill() is True, 'original SDK Close was not confirmed')
        try:
            connected = connect(client, ident)
        except SandboxNotFoundException:
            pass
        else:
            raise ValueError(f'closed branch remains visible: {connected.sandbox_id}')
        with httpx.Client(base_url=client.base_url,trust_env=False,timeout=TIMEOUT) as http:
            status = http.get('/files',params={'path':str(workload.root/'marker')},
                              headers={'X-Access-Token':sandbox._envd_access_token}).status_code
        require(status==401, 'original closed branch credential still authorizes data')
        if ordinal == 0:
            for sibling in sandboxes[1:]:
                require(connect(client, sibling.sandbox_id).files.read(MARKER, request_timeout=TIMEOUT)=='twelve',
                        'closing one branch changed sibling access or content')
        write_once(output/f'close-{ordinal}-readback.json', intent | dict(reconnect=404, old_token=401))



def run_restore_slice(client, sdk, routes, store, bundle, plan, workload, c, expected, physical, output,
                      *, whole_root_scope, fault_directory=None, failure_report=None):
    """Restore from C and return the confirmed SDK for a successful Restore."""
    output = private_path(output, directory=True)
    saved = bundle['save']['result']['outcome']['completion']['checkpoint']
    require(whole_root_scope==WHOLE_ROOT_SCOPE
            and saved['scope']==bundle['adoption']['plan']['scope']==whole_root_scope,
            'product-registered whole-root scope required before Restore')
    checkpoint, manifest = saved['checkpoint'], bundle['adoption']['manifest_sha256']
    verify_files(bundle,Path(bundle['adoption']['protected_path']),original=True)
    fault = FaultWitness(fault_directory,store.deadline,PREPARE_FAILURE) if fault_directory else None
    request, view = submit(routes,client,dict(kind='restore',expected=expected,checkpoint=checkpoint),
                           output,'whole-root-restore',fault=fault)
    key = routes.key(request)
    report = dict(operation=key)
    if fault is None:
        outcome = view['outcome']
        require(outcome['state']=='ready' and outcome['completion']['kind']=='restored',
                'original Restore did not publish restored')
        current = outcome['completion']['current']
        old,new = expected['execution'],current['execution']
        require(all(new[field]==old[field] for field in ('session','target','incarnation'))
                and new['generation']>old['generation'] and current['version']>expected['version'],
                'actual Restore selected a different target or no new generation')

    report['redis'] = store.center(key,request,view)
    writer = bytes(bundle['whole_root_material']['writer_runtime']).hex()

    def verify_prepared(host):
        require(host['reader_runtime_sha256']==writer,
                'Restore did not use the sealed whole-root self-reader')
        require(host['completed']==1 and host['evidence']==report['redis']['prepared'],
                'original Restore lacks matching physical preparation')

    replacement = None

    def observe_sdk(host):
        nonlocal replacement
        verify_prepared(host)
        # Published activation binds the SDK route before the old source and reader settle.
        report['protected_route'] = prove_restore_route(store,key,request,view,manifest,
                                                        host['evidence'][0],physical['source'])
        original_token = client.data_token
        try:
            replacement = connect(client,new['session'])
        except Exception as error:
            receipt = dict(operation=key, execution=new, observed_at_ns=time.time_ns(),
                           connect=connect_error_facts(error))
            if failure_report is not None:
                failure_report['sdk_connect_failure'] = receipt
            try:
                write_once(output/'whole-root-restore-connect-failure.json', receipt)
            except (OSError, ValueError):
                pass  # Preserve the original exception and the outer report facts.
            raise
        require(replacement._envd_access_token!=original_token,'Restore reused the original credential')
        client.sdk()
        require(client.data_token==replacement._envd_access_token,'replacement credential changed during readback')
        report['replacement_connect_running'] = original_running(client, after_sdk_connect=True)
        require(original_token in client.previous_tokens, 'original Restore credential missing from denial probe')
        client.assert_previous_tokens_closed()
        write_once(output/'whole-root-restore-authorization.json',
                   dict(operation=key, execution=new, protected_route=report['protected_route'],
                        replacement_connect_running=report['replacement_connect_running'],
                        original_credential_http=401, observed_at_ns=time.time_ns()))
        report['restored'] = restored_b(replacement, plan, workload, bundle['source']['sdk'],
                                        require_defaults=uses_sdk_defaults(saved['template_revision']))
        write_once(output/'whole-root-restore-sdk.json',
                   dict(operation=key, execution=new, restored=report['restored'],
                        observed_at_ns=time.time_ns()))

    report['host'] = store.read_work(checkpoint,manifest,key,1,
                                    on_prepared=observe_sdk if fault is None else None)
    if fault is not None:
        require(report['host']['reader_runtime_sha256']==writer,
                'Restore did not use the sealed whole-root self-reader')
        verify_failed_session_restore(client,sdk,workload,store,output,report,expected,view,key,
                                      c['worker'],physical,fault)
        report['root'] = system_view(sdk,plan,tree=True,marker='twenty')
    else:
        verify_prepared(report['host'])
        write_once(output/'whole-root-restore-reader-settled.json',
                   dict(operation=key, host=report['host'], observed_at_ns=time.time_ns()))
        report['source_retirement'] = store.finish_source(key,old)
        write_once(output/'whole-root-restore-source-settled.json',
                   dict(operation=key, execution=old, source_retirement=report['source_retirement'],
                        observed_at_ns=time.time_ns()))
    replay(routes,client,request,view)
    require(client.read_json('GET',PREFIX+'/checkpoints/'+path_id(checkpoint),key=client.owner_key)==saved,
            'Restore changed original public B')
    verify_files(bundle,Path(bundle['adoption']['protected_path']),original=True)
    write_once(output/'whole-root-restore-result.json', report)
    return replacement



def open_cold_slice(runtime, client, routes, store, bundle, output, deadline, *, count, reply_loss=False):
    """Open one original B without replacing its material, Save key or reader."""
    source = bundle['source']['physical']['source']
    save = bundle['save']['result']
    checkpoint = save['outcome']['completion']['checkpoint']
    require(save['operation']['deployment']==store.node['deployment_id']
            and save['operation']['owner']==client.owner
            and not original_process(source), 'original same-deployment retired B required before Fork')
    cid, manifest = checkpoint['checkpoint'], bundle['adoption']['manifest_sha256']
    verify_files(bundle, Path(bundle['adoption']['protected_path']), original=True)
    require(client.read_json('GET',PREFIX+'/checkpoints/'+path_id(cid),key=client.owner_key)==checkpoint,
            'original public B missing after parent exit')
    request, view = submit(routes, client, dict(kind='fork', count=count, source=dict(kind='checkpoint', checkpoint=cid)),
                           output, 'cold-fork', abandoned_fork_store=store if reply_loss else None)
    require(view['outcome']['state']=='ready' and view['outcome']['completion']['kind']=='forked',
            'original cold Fork did not become Ready')
    operation = routes.key(request)
    center = store.center(operation,request,view)
    [row] = store.matching(operation)
    host = store.read_work(cid,manifest,operation,count)
    authority = row['plan']
    require(authority['historical']['captured']==bundle['source']['execution']
            and authority['historical']['managed_create'] is not None
            and bytes(authority['input_manifest']).hex()==manifest
            and authority['input_adoption']==bundle['redis']['record']['progress']['disposition']['adoption']
            and host['completed']==count and host['evidence']==center['prepared'],
            'original Ready Fork lacks exact native Prepare or adopted B')
    write_once(output/'cold-authority.json',dict(row=row,center=center,host=host,authority=store.last_read))
    branches = [item['execution'] for item in view['outcome']['completion']['branches']]
    sessions = {branch['session'] for branch in branches}
    require(len(branches)==count and len(sessions)==1
            and all(branch['target']['kind']=='branch' for branch in branches), 'unexpected original cold batch')
    [session] = sessions
    carrier = runtime.record_running(session,deadline)
    for branch in branches:
        prove_new_carrier(carrier, bundle, view, branch, slots=2)
    if reply_loss:
        from training_checkpoint_fork_reply_loss import verify_replay

        replay(routes, client, request, view)
        witness = verify_replay(store, output, operation, request, view, cid, manifest, count,
                                dict(redis=center, host=host), label='cold-fork')
        write_once(output/'cold-fork-replay.json', witness)
    return view,branches,carrier,host


def settle_cold_slice(runtime, client, store, workload, output, deadline, view, carrier, sandboxes):
    close_cold_branches(client,workload,view,sandboxes,output)
    operation = view['operation']
    released = store.finish_branches(operation)
    while original_process(carrier['source']):
        time.sleep(min(.05,remaining(deadline)))
    original = runtime.destroy_evidence(carrier['session'],deadline)
    settlement = runtime.settlement_evidence(deadline)
    write_once(output/'cold-resource-settlement.json',
               dict(operation=operation,branch_settlement=released,carrier_release=original,settlement=settlement))
    return settlement


def run_cold_slice(runtime, client, routes, store, bundle, plan, workload, output, deadline, *, whole_root_scope,
                   reply_loss=False):
    """Cold product path in a deployment already holding the original B."""
    output = private_path(output,directory=True)
    checkpoint = bundle['save']['result']['outcome']['completion']['checkpoint']
    require(whole_root_scope==WHOLE_ROOT_SCOPE
            and checkpoint['scope']==bundle['adoption']['plan']['scope']==whole_root_scope,
            'product-registered whole-root scope required before Fork')
    view, _branches, carrier, host = open_cold_slice(runtime, client, routes, store, bundle, output, deadline,
                                                    count=2, reply_loss=reply_loss)
    require(host['reader_runtime_sha256']==bytes(bundle['whole_root_material']['writer_runtime']).hex(),
            'Fork did not use the sealed whole-root self-reader')
    sandboxes = verify_cold_branches(client,view,bundle,plan,workload,output,
                                    carrier=carrier,whole_root_scope=whole_root_scope)
    return settle_cold_slice(runtime,client,store,workload,output,deadline,view,carrier,sandboxes)


def run_legacy_cold_slice(runtime, client, routes, store, bundle, workload, output, deadline, *, read_selection):
    """Exercise an actual preserved workspace B in its original scope after upgrade."""
    output = private_path(output,directory=True)
    adoption = bundle['adoption']
    saved = bundle['save']['result']['outcome']['completion']['checkpoint']
    scope = saved['scope']
    require(scope in LEGACY_SCOPES and adoption['plan']['scope']==scope,
            'original legacy workspace scope required')
    view, [execution], carrier, _host = open_cold_slice(runtime,client,routes,store,bundle,output,deadline,count=1)
    selected = read_selection(view['operation'])
    require(selected['operation']==view['operation'] and selected['scope']==scope
            and selected['manifest_sha256']==adoption['manifest_sha256']
            and selected['mode'] in ('retained-runtime','upgraded-compatible-reader')
            and re.fullmatch(r'[0-9a-f]{64}',selected['runtime_sha256']),
            'original persisted reader selection unavailable or mismatched')
    write_once(output/'legacy-reader-selection.json',selected)
    sandbox = connect(client,execution['target']['branch'])
    require(run_command(sandbox,'test "$(id -u)" -eq 1000 && test -x /bin/sh && printf legacy')=='legacy',
            'legacy branch default command or UID failed')
    before = workload_witness(workload.observe(sandbox),12)
    after = workload_witness(workload.observe(sandbox,1),13)
    source = bundle['source']['sdk']
    require(before['pid']==after['pid']==source['pid'] and before['nonce']==after['nonce']==source['nonce']
            and before['start_ticks']==after['start_ticks'], 'legacy B worker PID, memory or FD differs')
    require(client.read_json('GET',PREFIX+'/checkpoints/'+path_id(saved['checkpoint']),key=client.owner_key)==saved,
            'legacy reader changed original public B')
    verify_files(bundle,Path(adoption['protected_path']),original=True)
    write_once(output/'legacy-sdk.json',dict(operation=view['operation'],scope=scope,before=before,after=after))
    settle_cold_slice(runtime,client,store,workload,output,deadline,view,carrier,(sandbox,))



def run_compatibility_slices(runtime, client, routes, store, legacy, new, plan, workloads, output, deadline,
                             *, read_selection):
    """Run old and new from their existing published Bs under one protected deployment."""
    output = private_path(output,directory=True)
    old_saved, new_saved = (bundle['save']['result']['outcome']['completion']['checkpoint']
                            for bundle in (legacy,new))
    require(old_saved['checkpoint']!=new_saved['checkpoint'] and old_saved['scope'] in LEGACY_SCOPES
            and new_saved['scope']==WHOLE_ROOT_SCOPE, 'separate original legacy and whole-root Bs required')
    for bundle in (legacy,new):
        key = bundle['save']['acceptance']['operation']
        match_saved_b(bundle,key,bundle['source']['execution'],store.node)
        require(key['owner']==client.owner and not original_process(bundle['source']['physical']['source']),
                'original owner and parent retirement required for both Bs')
        verify_files(bundle,Path(bundle['adoption']['protected_path']),original=True)
    old_output, new_output = output/'legacy-b', output/'new-b'
    old_output.mkdir(mode=0o700)
    new_output.mkdir(mode=0o700)
    run_legacy_cold_slice(runtime,client,routes,store,legacy,workloads['legacy'],old_output,deadline,
                          read_selection=read_selection)
    run_cold_slice(runtime,client,routes,store,new,plan,workloads['new'],new_output,deadline,
                   whole_root_scope=WHOLE_ROOT_SCOPE)
    write_once(output/'compatibility-settlement.json',dict(legacy=old_saved['checkpoint'],
        new=new_saved['checkpoint'],host=store.node,product_gc_settled=True))



def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest='mode',required=True)
    assets = modes.add_parser('packages')
    assets.add_argument('--manifest',required=True,type=Path)
    assets.add_argument('--manifest-sha256',required=True)
    assets.add_argument('--source',required=True,type=Path)
    old = modes.add_parser('old-b')
    for field in ('bundle','intent','database','material'):
        old.add_argument('--'+field,required=True,type=Path)
    for field in ('bundle-sha256','intent-sha256','node-id'):
        old.add_argument('--'+field,required=True)
    old.add_argument('--node-generation',required=True,type=int)
    args = parser.parse_args(argv)
    if args.mode=='packages':
        plan=read_package_assets(args.manifest,args.manifest_sha256,args.source)
        result=dict(groups={key:len(value) for key,value in plan.items()},manifest_sha256=args.manifest_sha256)
    else:
        bundle=original_json(args.bundle,2*1024**2,expected_sha256=args.bundle_sha256)
        intent=original_json(args.intent,65536,expected_sha256=args.intent_sha256)
        key=intent['operation']
        node=dict(deployment_id=key['deployment'],node_id=args.node_id,node_generation=args.node_generation)
        source=intent['request']['action']['expected']['execution']
        require(intent['request']==bundle['save']['request'] and args.node_generation>0,'original Save intent differs')
        checkpoint=match_saved_b(bundle,key,source,node)
        verify_sql(args.database,bundle['adoption'])
        verify_files(bundle,args.material,original=False)
        require(not original_process(bundle['source']['physical']['source']), 'original B parent VMM still running')
        result=dict(operation=key,checkpoint=checkpoint['checkpoint'],scope=checkpoint['scope'],
                    template_revision=checkpoint['template_revision'],candidate=bundle['candidate'],
                    parent_vmm_exited=True,material_identity_verified=True)
    print(json.dumps(result,sort_keys=True))
    return 0


if __name__=='__main__':
    raise SystemExit(main())
