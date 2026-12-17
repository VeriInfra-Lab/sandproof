#!/usr/bin/env python3
"""Trusted host E2E queue. No privileged GitHub runner; no external PR trigger.

Install this reviewed source on the host. Automatically observes only reviewed
protected promotion refs; other candidates require an exact-SHA allowlist. Dedicated
systemd batch units survive manager restarts. Unknown state is not a retry.
"""
import argparse
import base64
from contextlib import contextmanager
import fcntl
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import uuid

from tools.promotion_source import is_integration_source
from tools.benchmark_ci import (CHECK_NAME, aggregate, authorize, batch_result, check_name, cohort_policy, oracle_modes,
    instantiate_policy, private_path, remove_private_tree, run_identity, selection)
from tools.benchmark_tasks import canonical, digest, verify, pin_for
from tools.ci_github_app import (APIError, CHECK_PERMISSIONS, SOURCE_PERMISSIONS,
                               GitHubApp, REPOSITORY, Transport)
from tools.ci_runner_supervisor import atomic_json
from tools.system_acceptance import digest as file_digest, json_file, write_once
from tools.check_kvm_host import trusted_path
from tools.bounded_acceptance import prepared_ci_physical_profile
from tools.capture_acceptance import bind_settings as bind_capture_settings, validate_profile as validate_capture_profile
from tools import ci_e2e_artifacts as service_artifacts
from tools.ci_redis import check_material as redis_material
from tools.service_cgroup import service_identity
from tools.runtime_acceptance_budget import PREPARED_CI_MAX_ACTIVATION_BYTES

PREFIX = '/repos/' + REPOSITORY + '/'
REPO = 'https://github.com/' + REPOSITORY + '.git'
UNIT_PREFIX = 'sandproof-e2e-batch-'


def dataset_files(config):
    dataset = config.get('dataset', 'terminal-bench@2.1')  # Recover prior installed policies unchanged.
    pin = pin_for({'dataset': dataset})
    stem = Path(config['checkout']) / 'benchmarks' / ('terminal-bench-' + pin.version)
    registry = Path(config.get('task_registry', str(stem) + '.registry.json'))
    return dataset, Path(str(stem) + '.lock.json'), registry, Path(str(stem) + '-suites.json')


def validate_host_inputs(config):
    # One architecture, not an optional path beside the retired public host.
    if 'server' in config or config.get('prepare_candidate') is not True:
        raise ValueError('only offline-prepared center/host candidates are accepted')
    if type(config.get('dk_rounds')) is not int or config['dk_rounds'] != 6:
        raise ValueError('explicit fixed six-round DK churn sampling required')
    if (type(config.get('dk_checkpoint_tail_inputs')) is not int
            or not 16 <= config['dk_checkpoint_tail_inputs'] <= 128):
        raise ValueError('explicit finite DK checkpoint tail budget required')
    from tools.ci_e2e_prepare import build_environment, service_paths
    build_environment(config)
    service_paths(config)
    redis_material(Path(config['redis_material']), protected=True)
    tls_root = private_path(config['tls_material'], directory=True)
    host_roles = ('runtime',) if config.get('source_kind') == 'prepared-ci' else ('runtime', 'builder')
    tls_paths = {str(tls_root / name) for name in service_artifacts.tls_material_files(host_roles)}
    for path in tls_paths:
        value = private_path(path)
        if not 0 < value.stat().st_size <= 64 * 1024:
            raise ValueError('fixed bounded protected service TLS material required')
    identities = [service_identity(config[role + '_uid'], config[role + '_gid'])
                  for role in ('center', 'redis')]
    if (None in identities or identities[0][0] == identities[1][0]
            or type(config['uid_base']) is not int
            or any(identity[0] >= config['uid_base'] for identity in identities)):
        raise ValueError('independent non-root service identities outside instance UID pools required')
    staging = trusted_path(Path(config['service_staging_parent']))
    metadata = staging.stat()
    if not staging.is_dir() or metadata.st_uid != os.geteuid() or metadata.st_mode & 0o777 != 0o711:
        raise ValueError('independent protected traversable service staging parent required')
    for flag in ('policy_template', 'budget_profile', 'capture_profile'):
        if flag not in config:
            raise ValueError('explicit approved deployment input required: ' + flag)
        private_path(config[flag])
    if (type(config.get('physical_inode_budget')) is not int
            or not 0 < config['physical_inode_budget'] <= 2**32-1):
        raise ValueError('explicit bounded complete filesystem inode provision required')
    captures = validate_capture_profile(json_file(Path(config['capture_profile'])), len(host_roles))
    for path, expected in config['host_assets'].items():
        artifact = trusted_path(Path(path))
        from tools.system_acceptance import digest as file_digest
        if file_digest(artifact) != expected:
            raise ValueError('approved host artifact changed')
    if len({file_digest(tls_root / ('host-' + role + '.der')) for role in host_roles}) != len(host_roles):
        raise ValueError('distinct node TLS leaves required for runtime and builder')
    prepared = config.get('source_kind') == 'prepared-ci'
    required = tls_paths | {config[k] for k in ('kernel', 'rootfs', 'firecracker', 'jailer',
                                    'policy_template', 'budget_profile', 'capture_profile')}
    required.update(host['material_project'][tool]['path']
                    for host in captures for tool in ('chattr', 'lsattr'))
    for host in captures:
        for name in ('chattr', 'lsattr'):
            tool = host['material_project'][name]
            if config['host_assets'].get(tool['path']) != bytes(tool['sha256']).hex():
                raise ValueError('capture project tool differs from approved host asset')
    if prepared:
        if not config.get('ci_fixtures'):
            raise ValueError('prepackaged CI fixture manifest required')
        private_path(config['ci_fixtures'])
        required.add(config['ci_fixtures'])
        ceiling = config.get('prepared_ci_disk_budget_bytes')
        if type(ceiling) is not int or not 0 < ceiling <= PREPARED_CI_MAX_ACTIVATION_BYTES:
            raise ValueError('explicit prepared CI total disk ceiling at most 384 GiB required')
    else:
        if config.get('ci_fixtures') is not None:
            raise ValueError('CI fixtures require the explicit prepared-ci mode')
        required.add(config['proxy_binary'])
    if not required <= set(config['host_assets']):
        raise ValueError('host artifact fingerprints incomplete')
    if config.get('source_kind', 'oci') not in ('oci', 'dockerfile', 'prepared-ci'):
        raise ValueError('original environment source required')
    dataset = dataset_files(config)[0]
    expected_check = check_name(dataset, source_kind=config.get('source_kind'))
    if config.get('check_name', expected_check) not in (expected_check, expected_check + ' / diagnostic'):
        raise ValueError('check name differs from the dataset policy')
    if config.get('task_registry'):
        trusted_path(Path(config['task_registry']))
        if config['task_registry'] not in config['host_assets']:
            raise ValueError('external registry fingerprint missing')
    if config.get('prepare_candidate'):
        for name in ('uv', 'cargo'):
            if config[name] not in config['host_assets']:
                raise ValueError('prepared tool fingerprint missing')
        trusted_path(Path(config['toolchain_bin']))
    for name in ('scratch_parent', 'state_root', 'ci_state_root'):
        private_path(config[name], directory=True)
    from tools.envd_acceptance import policy as envd_policy
    envd_policy(config)


def git(*args, cwd=None, source_client=None, proxy=None):
    env = dict(os.environ, GIT_TERMINAL_PROMPT='0')
    if proxy:
        env.update(HTTPS_PROXY=proxy, HTTP_PROXY=proxy, https_proxy=proxy, http_proxy=proxy)
    if source_client is not None:
        # Short-lived repository-only read token, never in argv, Git config,
        # checkout, stdout or batch environment. No credential helper runs.
        token = source_client.access_token()
        header = 'Authorization: Basic ' + base64.b64encode(('x-access-token:' + token).encode()).decode()
        env.update(GIT_CONFIG_COUNT='1', GIT_CONFIG_KEY_0='http.https://github.com/.extraheader',
                   GIT_CONFIG_VALUE_0=header)
    return subprocess.check_output(['git', '-c', 'core.hooksPath=/dev/null',
        '-c', 'core.fsmonitor=false', '-c', 'credential.helper=', *args],
        cwd=cwd, env=env, text=True, stderr=subprocess.PIPE, timeout=300).strip()


def is_ancestor(base, candidate, *, cwd):
    try:
        git('merge-base', '--is-ancestor', base, candidate, cwd=cwd)
        return True
    except subprocess.CalledProcessError as error:
        if error.returncode != 1:
            raise  # Missing objects or corrupt history are not a negative answer.
        return False


def promotion_heads(*, source_client, proxy):
    expected = {'refs/heads/' + name for name in ('integration', 'main')}
    output = git('ls-remote', REPO, *sorted(expected), source_client=source_client, proxy=proxy)
    refs = {}
    for line in output.splitlines():
        fields = line.split()
        if (len(fields) != 2 or fields[1] not in expected or fields[1] in refs
                or re.fullmatch('[0-9a-f]{40}', fields[0]) is None):
            raise ValueError('protected promotion ref identity unknown')
        refs[fields[1]] = fields[0]
    if set(refs) != expected:
        raise ValueError('protected promotion refs incomplete')
    return {name.removeprefix('refs/heads/'): sha for name, sha in refs.items()}


PULLS_POLL_INTERVAL_SECONDS = 90


def promotion_branch_refs(*, source_client, proxy):
    output = git('ls-remote', '--heads', REPO, 'refs/heads/promotion/*',
                 source_client=source_client, proxy=proxy)
    refs = {}
    for line in output.splitlines():
        fields = line.split()
        if (len(fields) != 2 or not fields[1].startswith('refs/heads/promotion/')
                or re.fullmatch('[0-9a-f]{40}', fields[0]) is None):
            raise ValueError('promotion branch ref identity unknown')
        short = fields[1].removeprefix('refs/heads/')
        if short in refs:
            raise ValueError('promotion branch ref identity unknown')
        refs[short] = fields[0]
    return tuple(sorted(refs.items()))


class PullsCache:
    """Bound unauthenticated /pulls polling under GitHub's 60 req/hr IP quota.

    The E2E GitHub App intentionally omits ``pull_requests: read``, and
    unauthenticated conditional ``304 Not Modified`` responses still consume
    rate-limit quota. Gate REST calls on authenticated git ref changes and a
    bounded interval, and re-fetch freshly before admitting a promotion.
    """
    def __init__(self, fetch, *, interval=PULLS_POLL_INTERVAL_SECONDS, clock=time.monotonic):
        self._fetch = fetch
        self.interval = interval
        self.clock = clock
        self.signature = None
        self.pulls = None
        self.fetched_at = None
        self.blocked_until = 0.0

    def get(self, signature, *, active, force=False):
        if not active:
            self.signature = signature
            self.pulls = []
            self.fetched_at = self.clock()
            return [], True
        now = self.clock()
        if now < self.blocked_until:
            if not force and self.pulls is not None and signature == self.signature:
                return self.pulls, False
            raise APIError(429, max(1, int(self.blocked_until - now) + 1))
        stale = (force or self.pulls is None or signature != self.signature
                 or self.fetched_at is None or (now - self.fetched_at) >= self.interval)
        if not stale:
            return self.pulls, False
        try:
            rows = self._fetch()
        except APIError as error:
            if error.status in (403, 429) and error.retry_after > 0:
                self.blocked_until = now + error.retry_after
            raise
        self.signature = signature
        self.pulls = rows
        self.fetched_at = now
        self.blocked_until = 0.0
        return rows, True


def select_promotion(refs, floor, pulls, ancestor, ready):
    """Run KVM only for the exact integrated source of a live main promotion."""
    if (set(refs) != {'integration', 'main'}
            or any(re.fullmatch(r'[0-9a-f]{40}', value or '') is None for value in (*refs.values(), floor))
            or not isinstance(pulls, list) or len(pulls) >= 100):
        raise ValueError('invalid protected promotion inventory')
    matches = []
    for pr in pulls:
        head, base = pr['head'], pr['base']
        source, sha = head['ref'], head['sha']
        if (re.fullmatch(r'[0-9a-f]{40}', sha or '') is None
                or pr['state'] != 'open' or pr['draft'] is not False
                or not is_integration_source(source, sha) or base['ref'] != 'main'
                or base['sha'] != refs['main'] or sha == base['sha']
                or any((side.get('repo') or {}).get('full_name') != REPOSITORY for side in (head, base))):
            continue
        if ((source == 'integration' and sha != refs['integration'])
                or not ancestor(sha, refs['integration']) or not ancestor(floor, sha)
                or not ancestor(base['sha'], sha)):
            continue
        matches.append((pr['number'], source, sha))
    if len(matches) > 1:
        raise ValueError('multiple live main promotions require operator selection')
    if matches:
        pull, source, head = matches[0]
        if ready(head, pull, refs['main']):
            return source, 'main', head, refs['main']
    return None


class Checks:
    def __init__(self, api):
        self.api = api

    def ordinary_ready(self, candidate, app_id):
        """Do not pause the shared host before the promotion's ordinary CI."""
        return self.ordinary_receipts(candidate, app_id) is not None

    def ordinary_receipts(self, candidate, app_id, *, pull=None, base=None):
        if type(app_id) is not int or app_id <= 0:
            raise ValueError('ordinary CI App identity is not approved')
        found = self.api.request('GET', PREFIX + 'commits/' + candidate + '/check-runs?per_page=100&filter=all')
        if found['total_count'] > 100 or found['total_count'] != len(found['check_runs']):
            raise ValueError('check inventory exceeds fixed limit')
        receipts, suites = {}, set()
        for name in ('sdk-contract', 'harbor-inputs', 'pr-title', 'pr-policy'):
            matches = [r for r in found['check_runs'] if r.get('name') == name
                       and r.get('head_sha') == candidate and (r.get('app') or {}).get('id') == app_id]
            if pull is not None:
                matches = [r for r in matches if any(p.get('number') == pull
                    and p['head'].get('sha') == candidate and p['base'].get('sha') == base
                    for p in r.get('pull_requests', []))]
            if not matches:
                return None
            latest = max(matches, key=lambda r: r['id'])
            if latest.get('status') != 'completed' or latest.get('conclusion') != 'success':
                return None
            receipts[name] = latest['id']
            suites.add((latest.get('check_suite') or {}).get('id'))
        if pull is not None and (len(suites) != 1 or None in suites):
            return None
        return receipts

    def ensure(self, state, save):
        if state.get('check_id') is not None:
            return state['check_id']
        found = self.api.request('GET', PREFIX + 'commits/' + state['candidate'] + '/check-runs?per_page=100&filter=all')
        if found['total_count'] > 100:
            raise ValueError('check inventory exceeds fixed limit')
        matches = [r for r in found['check_runs'] if r.get('external_id') == state['id']
                   and r.get('name') == state.get('check_name', CHECK_NAME) and r.get('head_sha') == state['candidate']
                   and r.get('app', {}).get('id') == self.api.app_id]
        if len(matches) > 1:
            raise ValueError('duplicate check identity')
        if matches:
            state['check_id'] = matches[0]['id']
            save()
            return state['check_id']
        if state.get('check_post_pending'):
            raise ValueError('check creation reply unknown; no blind repeat')
        state['check_post_pending'] = True
        save()  # Intent BEFORE the API mutation.
        created = self.api.request('POST', PREFIX + 'check-runs', dict(name=state.get('check_name', CHECK_NAME),
            head_sha=state['candidate'], external_id=state['id'], status='in_progress',
            output=dict(title=state.get('dataset', 'terminal-bench@2.1') + ' 验收进行中',
                summary='配置选定 ' + str(len(state['expected'])) + ' 题；范围和配置绑定本次提交。失败和清理未知均不会绿灯。')))
        if created.get('head_sha') != state['candidate'] or created.get('external_id') != state['id']:
            raise ValueError('created check identity mismatch')
        state['check_id'] = created['id']
        save()
        return state['check_id']

    def finish(self, state, result):
        conclusion = 'success' if result['passed'] else 'failure'
        rows = ['固定版本：' + result['dataset'] + '；范围：' + result['scope'] + '。',
                '基线：' + result.get('baseline', 'original tasks') + '；原解答与评分：' + str(result.get('original_oracle_verifier')) + '。',
                '通过数量：' + str(sum(r['status'] == 'passed' for r in result['tasks'])) + '/' + str(len(result['required_tasks'])) + '。',
                '未运行、评分失败、超时及清理未知均按失败处理；没有使用付费模型。']
        rows.extend(r['name'] + ': ' + str(r['status']) + ' (' + r.get('oracle_mode', 'original') + ')' for r in result['tasks'])
        if 'rust_envd' in result:
            rows.append('同候选 Rust envd 实机阶段：通过；原 SDK 双端/输入/PTY/期限、文件及所选故障组和精确清理均已确认。默认 Go 模板未因此切换。')
        output = dict(title='配置题集验收通过' if result['passed'] else '配置题集验收未通过',
                      summary='\n\n'.join(rows))
        if state.get('promotion') and state.get('candidate_tree'):
            output['text'] = json.dumps(dict(schema=1, head=state['candidate'], base=state['base'],
                tree=state['candidate_tree'], **state['promotion']), sort_keys=True)
        self.api.request('PATCH', PREFIX + 'check-runs/' + str(state['check_id']), dict(
            status='completed', conclusion=conclusion, output=output))


@contextmanager
def admission_guard(root):
    with open(root / 'admission.lock', 'a',
              opener=lambda p, f: os.open(p, f | os.O_NOFOLLOW, 0o600)) as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        yield


class HostLease:
    def __init__(self, root, identity):
        self.root, self.identity = private_path(root, directory=True), identity

    def pause(self):
        with admission_guard(self.root):
            marker = self.root / 'paused'
            if marker.exists():
                if json_file(marker) != {'e2e': self.identity}:
                    raise ValueError('host paused by another operator')
            else:
                write_once(marker, {'e2e': self.identity})

    def exclusive(self):
        with admission_guard(self.root):
            if json_file(self.root / 'paused') != {'e2e': self.identity}:
                raise ValueError('pause identity changed')
            if json_file(self.root / 'state.json'):
                return False  # Includes cleanup-unknown leases; wait, never cancel.
            units = subprocess.check_output(['systemctl', 'list-units', '--all', '--plain', '--no-legend',
                '--state=active,activating,deactivating', 'sandproof-ci-worker-*.service'], text=True, timeout=20)
            if units.strip():
                return False
            marker = self.root / 'exclusive-host'
            if marker.exists():
                if json_file(marker) != {'e2e': self.identity}:
                    raise ValueError('another exclusive host owner')
            else:
                write_once(marker, {'e2e': self.identity})
            return True

    def release(self):
        with admission_guard(self.root):
            for name in ('exclusive-host', 'paused'):
                marker = self.root / name
                if marker.exists():
                    if json_file(marker) != {'e2e': self.identity}:
                        raise ValueError('host marker belongs to another owner')
                    marker.unlink()


def unit_state(name):
    if re.fullmatch(r'sandproof-e2e-(?:batch|prepare)-[0-9a-f]{32}\.service', name) is None:
        raise ValueError('unit identity invalid')
    response = subprocess.run(['systemctl', 'show', name,
        '--property=LoadState,ActiveState,ExecMainCode,ExecMainStatus'], capture_output=True, text=True, timeout=20)
    fields = dict(line.split('=', 1) for line in response.stdout.splitlines() if '=' in line)
    if response.returncode or fields.get('LoadState') not in ('loaded', 'not-found'):
        raise ValueError('batch unit state unknown')
    return fields


def launch(batch):
    # No management credential, caller environment or arbitrary command string
    # is passed. A systemd-owned batch continues if this manager is restarted.
    subprocess.run(['systemd-run', '--unit=' + batch['unit'], '--property=Type=exec',
        '--property=RemainAfterExit=yes', '--property=UMask=0077',
        '--property=WorkingDirectory=' + batch['checkout'],
        '--property=StandardOutput=journal', '--property=StandardError=journal',
        '--property=LogRateLimitIntervalSec=60', '--property=LogRateLimitBurst=100',
        '--property=RuntimeMaxSec=' + str(batch['deadline_seconds']),
        '--property=TimeoutStopSec=900', '--property=KillSignal=SIGINT', '--property=KillMode=process',
        '--setenv=PYTHONPATH=' + batch['checkout'], *batch['command']], check=True, capture_output=True, timeout=30)


class Supervisor:
    def __init__(self, config, checks=None):
        self.config = config
        self.root = private_path(config['state_root'], directory=True)
        self.path = self.root / 'state.json'
        self.state = json_file(self.path, limit=4 * 1024 * 1024) if self.path.exists() else None
        if self.state and self.state.get('architecture') != service_artifacts.ARCHITECTURE:
            raise ValueError('retired single-server state cannot cover a center/host candidate')
        if self.state and self.state['phase'] not in ('done', 'blocked'):
            # Never use a new configuration or checkout for an in-flight run.
            self.config = self.state['configuration']
        self.checks = checks

    def save(self):
        atomic_json(self.path, self.state)

    def publish_terminal(self):
        if not self.state.get('check_publish_pending'):
            return
        if self.checks is None:
            raise ValueError('original check publication needs its authorized client')
        self.checks.ensure(self.state, self.save)
        # PATCH of this exact check is idempotent. The durable result is never
        # rerun when its completion receipt is lost.
        self.checks.finish(self.state, self.state['result'])
        self.state['check_publish_pending'] = False
        self.save()

    def terminal(self, result, *, phase, reason=None):
        self.state.update(result=result, phase=phase, check_publish_pending=self.checks is not None)
        if reason:
            self.state['reason'] = reason
        self.save()  # Terminal evidence BEFORE API mutation, including failure.
        self.publish_terminal()

    def block(self, reason):
        result = aggregate(self.state['candidate'],
            [b['result'] for b in self.state['batches'] if 'result' in b], self.state['expected'],
            all_tasks=self.state.get('all_tasks'), dataset=self.state.get('dataset', 'terminal-bench@2.1'),
            **self.result_policy())
        result['passed'] = False
        self.terminal(result, phase='blocked', reason=reason)

    def result_policy(self):
        if self.config.get('source_kind') == 'prepared-ci':
            return dict(source_kind='prepared-ci',
                expected_fixture_sha256=self.config['host_assets'][self.config['ci_fixtures']])
        return {}

    def verified_candidate(self):
        """Reobserve BOTH sealed actual binaries, not a build's exit code alone."""
        from tools.ci_e2e_prepare import build_environment, contract_versions, service_paths
        paths = service_paths(self.config)
        expected = self.root / (self.state['id'] + '-candidate-artifacts.json')
        if self.state.get('candidate_manifest') != str(expected):
            raise ValueError('exact supervised candidate manifest required')
        saved = json_file(private_path(expected), limit=16 * 1024)
        manifest = service_artifacts.load(expected, candidate=self.state['candidate'],
            paths=paths, versions=saved.get('versions'))
        environment = build_environment(self.config)
        for binary in paths.values():
            if contract_versions(binary, environment) != manifest['versions']:
                raise ValueError('actual service contract versions differ from the candidate receipt')
        # Reject replacement during the metadata probes too.
        return service_artifacts.load(expected, candidate=self.state['candidate'],
            paths=paths, versions=manifest['versions'])

    def begin(self, candidate, base, observed_promotion=None, *, recovery=None):
        if observed_promotion is not None and self.config.get('auto_promotions') is not True:
            raise ValueError('automatic promotion policy is not enabled')
        authorize(candidate, approved_commits=self.config['approved_commits'],
                  observed_promotion=observed_promotion)
        validate_host_inputs(self.config)
        checkout = private_path(self.config['checkout'], directory=True)
        if git('rev-parse', 'HEAD', cwd=checkout) != candidate or git('status', '--porcelain', cwd=checkout):
            raise ValueError('clean operator-prepared exact candidate checkout required')
        # A changed target cannot be covered by a check of an unrelated tree.
        # Strict branch protection is still required for the final merge race.
        git('merge-base', '--is-ancestor', base, candidate, cwd=checkout)
        dataset, lock_path, registry, catalog = dataset_files(self.config)
        lock = verify(json_file(lock_path, limit=8*1024*1024), registry, Path(self.config['task_source']))
        if lock['dataset'] != dataset:
            raise ValueError('dataset configuration differs from the verified lock')
        manifest = json_file(catalog)
        if digest(canonical(manifest)) != self.config['selection_sha256']:
            raise ValueError('selection catalog changed; operator review required')
        batches = selection(lock, manifest, self.config['selection'])
        modes = oracle_modes(lock, manifest)
        template = json_file(Path(self.config['policy_template']))
        for names in batches:
            cohort_policy(template, len(names))  # Before state creation or host pause.
        if self.config['source_kind'] == 'prepared-ci':
            if dataset != 'terminal-bench@2.0' or any(modes[n] != 'original' for b in batches for n in b):
                raise ValueError('prepackaged CI requires the fixed original 2.0 solutions')
            prepared_ci_physical_profile(template, kernel_bytes=Path(self.config['kernel']).stat().st_size,
                runtime_bytes=Path(self.config['firecracker']).stat().st_size,
                disk_budget_bytes=self.config['prepared_ci_disk_budget_bytes'])
        elif self.config['source_kind'] != manifest['source_kind']:
            raise ValueError('environment preparation differs from the frozen subset policy')
        promotion = (dict(source=observed_promotion[0], target=observed_promotion[1])
                     if observed_promotion else None)
        identity = run_identity(candidate, base, self.config, manifest, lock, promotion=promotion)
        if self.state:
            if self.state.get('check_publish_pending'):
                raise ValueError('original check completion receipt remains unresolved')
            if self.state['id'] != identity and self.state['phase'] != 'done' and recovery is None:
                raise ValueError('unresolved original run; cannot admit a replacement')
            if self.state['id'] == identity:
                if recovery is not None:
                    raise ValueError('recovery cannot restart the same original run')
                return  # Never repeat the same candidate/base/config identity.
            archive = self.root / (self.state['id'] + '.json')
            if not archive.exists():
                write_once(archive, self.state)
        self.state = dict(id=identity, architecture=service_artifacts.ARCHITECTURE,
            candidate=candidate, base=base, phase='waiting', configuration=self.config,
            candidate_tree=git('rev-parse', 'HEAD^{tree}', cwd=checkout),
            dataset=dataset,
            promotion=promotion,
            dk=dict(phase='new'),
            batches=[dict(names=names, oracle_mode=modes[names[0]], phase='new') for names in batches],
            expected=[name for names in batches for name in names], check_id=None,
            check_name=self.config.get('check_name', check_name(dataset, source_kind=self.config.get('source_kind'))),
            all_tasks=[row['name'] for row in lock['tasks']],
            task_inputs={t['name']: dict(files_sha256=t['files_sha256'], requirements=t['requirements'])
                         for t in lock['tasks'] if t['name'] in {n for b in batches for n in b}})
        if recovery is not None:
            self.state['operator_recovery'] = recovery
        self.save()

    def prepare_dk(self):
        """Persist one exact fault-group intent before launching ANY Harbor task."""
        config=self.config
        validate_host_inputs(config)
        self.verified_candidate()
        checkout=Path(config['checkout'])
        entry=trusted_path(checkout/'tests/system/center_host_faults.py')
        if not entry.is_file():
            raise ValueError('mandatory real DK producer missing; no Harbor launch permitted')
        from tools.system_acceptance import digest as file_digest
        stale_sha = self.state.get('stale_probe_sha256')
        if (not isinstance(stale_sha, str) or not re.fullmatch(r'[0-9a-f]{64}', stale_sha)
                or file_digest(trusted_path(Path(config['stale_probe']))) != stale_sha):
            raise ValueError('same-candidate stale action probe missing or changed')
        root=private_path(config['scratch_parent'],directory=True)/uuid.uuid4().hex[:8]
        capture_file=self.capture_settings(root, [root], 'dk')
        command=[str(checkout/'benchmarks/.venv/bin/python'),str(entry)]
        for flag in ('center','host','redis_material','tls_material','service_staging_parent',
                     'center_uid','center_gid','redis_uid','redis_gid','jailer','firecracker',
                     'kernel','rootfs','uid_base','scratch_parent','cgroup_parent','service_cgroup_parent'):
            command.extend(['--'+flag.replace('_','-'),str(config[flag])])
        command.extend(['--candidate-manifest',self.state['candidate_manifest'],
            '--capture-settings',str(capture_file),
            '--physical-inodes',str(config['physical_inode_budget']),
            '--run-root',str(root),'--run-identity',self.state['id'],
            '--service-cgroup-record',str(root/'service-cgroup.json'),
            '--stale-probe',config['stale_probe'],'--stale-probe-sha256',stale_sha,
            '--service-profile',config['budget_profile'], '--rounds',str(config['dk_rounds']),
            '--checkpoint-tail-inputs',str(config['dk_checkpoint_tail_inputs'])])
        if config.get('source_kind') == 'prepared-ci':
            command.extend(['--activation-ceiling-bytes',str(config['prepared_ci_disk_budget_bytes'])])
        from tools.ci_e2e_prepare import check_candidate_arguments
        check_candidate_arguments(command, config)
        self.state['dk'].update(root=str(root),command=command,checkout=str(checkout),
            deadline_seconds=7200,unit=UNIT_PREFIX+uuid.uuid4().hex+'.service',phase='launching')
        self.save()  # A lost launch acknowledgement never permits another group.

    def capture_settings(self, root, pools, label):
        """Persist fresh per-run paths/identity with unchanged approved limits."""
        profile=json_file(private_path(self.config['capture_profile']),limit=65536)
        count=1 if self.config.get('source_kind')=='prepared-ci' else 2
        hosts=validate_capture_profile(profile,count)
        # DK uses the runtime pool only; its approved project is unchanged.
        settings=bind_capture_settings(dict(schema_version=1,hosts=hosts[:len(pools)]),pools)
        output=self.root/(self.state['id']+'-'+label+'-capture.json')
        write_once(output,settings)
        return output

    def observe_dk(self):
        """Require real six-case/role/cleanup evidence; no old-chain fallback."""
        group=self.state.get('dk')
        if not isinstance(group,dict):
            self.block('mandatory_fault_group_identity_unknown')
            return False
        if group['phase']=='done':
            result=group.get('result')
            service_artifacts.require_dk(result,candidate=self.state['candidate'],
                expected_service_data=result.get('service_data') if isinstance(result,dict) else None)
            return True
        if group['phase']=='new':
            try:
                self.prepare_dk()
                launch(group)
            except (OSError,ValueError,TimeoutError):
                self.block('mandatory_fault_group_preparation_or_launch_unknown')
                return False
            group['phase']='running'
            self.save()
            return False
        fields=unit_state(group['unit'])
        if fields.get('ActiveState') in ('activating','deactivating') or (
                fields.get('ActiveState')=='active' and fields.get('ExecMainCode')=='0'):
            return False
        if fields.get('ExecMainCode')!='1':
            self.block('mandatory_fault_group_termination_unknown')
            return False
        root=Path(group['root'])
        try:
            if group['phase']!='reclaiming':
                manifest=self.verified_candidate()
                report=json_file(private_path(root/'report.json'),limit=4*1024**2)
                service_artifacts.require_service_boundary(report,manifest)
                execution=service_artifacts.require_execution_manifest(report.get('execution_manifest'),manifest,
                    expected=json_file(private_path(root/'execution-manifest.json'),limit=32768))
                service_artifacts.require_process_evidence(report.get('service_processes'),execution)
                from tools.system_acceptance import digest as file_digest
                if (execution['run_id']!=self.state['id']
                        or execution['candidate_manifest_sha256']!=file_digest(Path(self.state['candidate_manifest']))
                        or fields.get('ExecMainStatus')!='0'
                        or json_file(private_path(root/'service-cleanup.json')).get('removed') is not True):
                    raise ValueError('fault group candidate, actual execution or exact cleanup unconfirmed')
                result=service_artifacts.require_dk(report.get('dk'),candidate=self.state['candidate'],
                    expected_service_data=execution['service_data'])
                if result['execution_manifest_sha256']!=file_digest(root/'execution-manifest.json'):
                    raise ValueError('fault group cases do not bind its original execution receipt')
                group.update(result=result,root_identity=[root.stat().st_dev,root.stat().st_ino],phase='reclaiming')
                self.save()
            # The root-owned result retained the checked original projection
            # before role roots were reclaimed; a restart cannot accept a new
            # summary's self-declared budget in its place.
            result=group.get('result')
            service_artifacts.require_dk(result,candidate=self.state['candidate'],
                expected_service_data=result.get('service_data') if isinstance(result,dict) else None)
            if root.exists():
                remove_private_tree(root,group['root_identity'])
            subprocess.run(['systemctl','stop',group['unit']],check=True,capture_output=True,timeout=20)
            group['phase']='done'
            self.save()
            return True
        except (OSError,ValueError):
            self.block('mandatory_fault_group_failed_or_cleanup_unknown')
            return False

    def prepare(self, batch, index):
        config = self.config
        validate_host_inputs(config)
        manifest = self.verified_candidate()
        checkout = Path(config['checkout'])
        root = private_path(config['scratch_parent'], directory=True) / uuid.uuid4().hex[:8]
        namespaces = [uuid.uuid4().hex[:16], uuid.uuid4().hex[:16]]
        pool_count=1 if config.get('source_kind')=='prepared-ci' else 2
        capture_file=self.capture_settings(root,[root/str(index) for index in range(pool_count)],str(index))
        policy = instantiate_policy(json_file(Path(config['policy_template'])), root, namespaces,
                                    job_count=len(batch['names']))
        if self.state.get('window_helper_sha256'):
            from tools.system_acceptance import digest as file_digest
            if file_digest(trusted_path(Path(config['window_helper']))) != self.state['window_helper_sha256']:
                raise ValueError('prepared window reducer changed')
            helper = policy['public']['bounded_builds']['helper']
            helper.update(path=config['window_helper'], sha256=self.state['window_helper_sha256'])
        policy_file = self.root / (self.state['id'] + '-' + str(index) + '-policy.json')
        write_once(policy_file, policy)
        args = [str(checkout / 'benchmarks/.venv/bin/python'), str(checkout / 'tests/system/harbor_generic_chain.py')]
        for flag in ('center', 'host', 'redis_material', 'tls_material', 'service_staging_parent',
                     'center_uid', 'center_gid', 'redis_uid', 'redis_gid',
                     'firecracker', 'jailer', 'kernel', 'rootfs', 'tools',
                     'scratch_parent', 'cgroup_parent', 'build_cgroup_parent', 'service_cgroup_parent',
                     'uid_base', 'budget_profile'):
            args.extend(['--' + flag.replace('_', '-'), str(config[flag])])
        args.extend(['--candidate-manifest', self.state['candidate_manifest'],
                     '--capture-settings',str(capture_file),
                     '--physical-inodes',str(config['physical_inode_budget']),
                     '--run-identity', self.state['id'],
                     '--service-cgroup-record',str(root/'service-cgroup.json')])
        if config.get('source_kind') == 'prepared-ci':
            args.extend(['--ci-fixtures', config['ci_fixtures'],
                         '--prepared-ci-disk-budget-bytes', str(config['prepared_ci_disk_budget_bytes'])])
        else:
            for flag in ('proxy_binary', 'proxy_sha256'):
                args.extend(['--' + flag.replace('_', '-'), str(config[flag])])
        _, lock_path, registry, _ = dataset_files(config)
        args.extend(['--registry', str(registry),
            '--source', config['task_source'], '--lock', str(lock_path),
            '--bounded-policy', str(policy_file), '--run-root', str(root),
            '--namespace', namespaces[0], '--build-namespace', namespaces[1],
            '--oracle-mode', batch.get('oracle_mode', 'original'), '--source-kind', config.get('source_kind', 'oci')])
        if config.get('source_kind') != 'prepared-ci':
            args.append('--temporarily-forward')
        if config.get('docker_hub_mirror') and config.get('source_kind') != 'prepared-ci':
            args.extend(['--docker-hub-mirror', config['docker_hub_mirror']])
        for name in batch['names']:
            args.extend(['--task', name])
        from tools.ci_e2e_prepare import check_candidate_arguments
        check_candidate_arguments(args, config)
        batch.update(root=str(root), command=args, checkout=str(checkout),
            services=service_artifacts.public_identity(manifest),
            deadline_seconds=int(sum(sum(self.state['task_inputs'][name]['requirements'][key]
                for key in ('build_timeout_sec', 'agent_timeout_sec', 'verifier_timeout_sec'))
                for name in batch['names'])) + 7200,
            unit=UNIT_PREFIX + uuid.uuid4().hex + '.service', phase='launching')
        self.save()  # Intent before launching; original identity survives crash.

    def finish_envd_failure(self, group, expected):
        from tools import envd_acceptance as envd
        envd.require_cleanup(group['cleanup'],candidate=self.state['candidate'],
            run_id=self.state['id'],expected_guest=expected)
        # The durable failed phase already forbids a replay. Reporting/API
        # failures must not keep ordinary CI paused after physical recovery.
        HostLease(Path(self.config['ci_state_root']),self.state['id']).release()
        result=aggregate(self.state['candidate'],[],self.state['expected'],
            all_tasks=self.state.get('all_tasks'),dataset=self.state.get('dataset','terminal-bench@2.1'),
            **self.result_policy())
        result['passed']=False
        # "done" means terminal, not passed, as for original preparation
        # failure. The same identity never reruns; a NEW candidate may start.
        self.terminal(result,phase='done',reason='rust_envd_checks_failed_cleanup_confirmed')
        return False

    def observe_envd(self):
        """Use the same host lease and candidate, never a privileged PR job."""
        from tools import envd_acceptance as envd
        try:
            value = envd.policy(self.config)
            if value is None:
                if 'envd' in self.state:
                    raise ValueError('in-flight Rust stage cannot become a Go-only run')
                return True  # No Rust result is published for the existing Go gate.
            expected = envd.identity(dict(self.config, candidate=self.state['candidate'],
                                          candidate_manifest=self.state['candidate_manifest']))
        except (OSError,ValueError):
            self.block('rust_envd_candidate_identity_unknown')
            return False
        group = self.state.setdefault('envd', dict(phase='new'))
        if group['phase'] == 'done':
            envd.require_result(group['result'], candidate=self.state['candidate'],
                                run_id=self.state['id'], expected_guest=expected)
            return True
        if group['phase'] == 'failed':
            # This durable phase exists only AFTER the exact failed unit was
            # stopped and its physical/service cleanup independently validated.
            return self.finish_envd_failure(group,expected)
        if group['phase'] == 'new':
            self.verified_candidate()
            root = Path(self.config['scratch_parent']) / uuid.uuid4().hex[:8]
            fields = ('checkout', 'center', 'host', 'kernel', 'firecracker', 'jailer', 'tools',
                'redis_material', 'tls_material', 'service_staging_parent', 'center_uid', 'center_gid',
                'redis_uid', 'redis_gid', 'uid_base', 'scratch_parent', 'cgroup_parent',
                'build_cgroup_parent', 'service_cgroup_parent', 'window_helper', 'budget_profile',
                'host_assets', 'rust_envd_acceptance')
            config = {key:self.config[key] for key in fields}
            config.update(candidate=self.state['candidate'], candidate_manifest=self.state['candidate_manifest'],
                          run_id=self.state['id'], run_root=str(root), budget_profile=value['budget_profile'])
            path = self.root / (self.state['id'] + '-envd.json')
            write_once(path, config)
            checkout = Path(self.config['checkout'])
            group.update(root=str(root), checkout=str(checkout), phase='launching',
                command=[str(checkout/'benchmarks/.venv/bin/python'),
                         str(checkout/'tests/system/envd_acceptance.py'),'--config',str(path)],
                unit=UNIT_PREFIX+uuid.uuid4().hex+'.service',deadline_seconds=3600)
            self.save()  # Lost launch reply is unknown, never permission to relaunch.
            launch(group)
            group['phase'] = 'running'
            self.save()
            return False
        fields = unit_state(group['unit'])
        if fields.get('ActiveState') in ('activating','deactivating') or (
                fields.get('ActiveState')=='active' and fields.get('ExecMainCode')=='0'):
            return False
        try:
            if fields.get('ExecMainCode')!='1' or fields.get('ExecMainStatus') is None:
                raise ValueError('envd stage failed or termination unknown')
            root = Path(group['root'])
            if group['phase'] != 'reclaiming':
                report=json_file(private_path(root/'report.json'),limit=4*1024**2)
                manifest=self.verified_candidate()
                service_artifacts.require_service_boundary(report,manifest)
                execution=service_artifacts.require_execution_manifest(report.get('execution_manifest'),manifest,
                    expected=json_file(private_path(root/'execution-manifest.json'),limit=32768))
                service_artifacts.require_process_evidence(report.get('service_processes'),execution)
                from tools.system_acceptance import digest as file_digest
                if (execution['run_id']!=self.state['id']
                        or execution['candidate_manifest_sha256']!=file_digest(Path(self.state['candidate_manifest']))
                        or json_file(private_path(root/'service-cleanup.json')).get('removed') is not True):
                    raise ValueError('envd original execution or service cleanup unconfirmed')
                cleanup=envd.require_cleanup(report,candidate=self.state['candidate'],
                    run_id=self.state['id'],expected_guest=expected)
                if fields['ExecMainStatus']!='0':
                    if report.get('status')!='failed':
                        raise ValueError('failed unit has no original failed report')
                    subprocess.run(['systemctl','stop',group['unit']],check=True,capture_output=True,timeout=20)
                    group.update(phase='failed',cleanup=cleanup)
                    self.save()  # Failure and safe recovery, NEVER a success.
                    return self.finish_envd_failure(group,expected)
                result=envd.require_result(report,candidate=self.state['candidate'],
                    run_id=self.state['id'],expected_guest=expected)
                group.update(result=result,root_identity=[root.stat().st_dev,root.stat().st_ino],phase='reclaiming')
                self.save()
            envd.require_result(group['result'],candidate=self.state['candidate'],
                                run_id=self.state['id'],expected_guest=expected)
            if root.exists():
                remove_private_tree(root,group['root_identity'])
            subprocess.run(['systemctl','stop',group['unit']],check=True,capture_output=True,timeout=20)
            group['phase']='done'
            self.save()
            return True
        except (OSError,ValueError):
            self.block('rust_envd_failed_or_cleanup_unknown')
            return False

    def tick(self):
        state = self.state
        if not state:
            return
        if state['phase'] in ('done', 'blocked'):
            self.publish_terminal()
            return
        if self.checks:
            self.checks.ensure(state, self.save)
        lease = HostLease(Path(self.config['ci_state_root']), state['id'])
        if state['phase'] == 'waiting':
            if state.get('promotion'):
                if self.checks is None:
                    raise ValueError('promotion requires authorized GitHub check observation')
                if not self.checks.ordinary_ready(state['candidate'], self.config.get('ordinary_check_app_id')):
                    return
            lease.pause()
            if not lease.exclusive():
                return
            state['phase'] = 'preparing'
            self.save()
        if state['phase'] == 'preparing':
            if 'prepare_unit' not in state:
                state['prepare_unit'] = 'sandproof-e2e-prepare-' + uuid.uuid4().hex + '.service'
                state['candidate_manifest'] = str(self.root / (state['id'] + '-candidate-artifacts.json'))
                preparation = dict(self.config, candidate=state['candidate'],
                                   candidate_manifest=state['candidate_manifest'])
                prepare_path = self.root / (state['id'] + '-prepare.json')
                write_once(prepare_path, preparation)
                self.save()
                subprocess.run(['systemd-run', '--unit=' + state['prepare_unit'],
                    '--property=Type=exec', '--property=RemainAfterExit=yes', '--property=UMask=0077',
                    '--property=MemoryMax=3G', '--property=CPUQuota=200%',
                    '--property=WorkingDirectory=' + self.config['control_checkout'],
                    '--setenv=PYTHONPATH=' + self.config['control_checkout'],
                    sys.executable, '-E', '-s', '-m', 'tools.ci_e2e_prepare', '--config', str(prepare_path)],
                    check=True, capture_output=True, timeout=30)
                return
            fields = unit_state(state['prepare_unit'])
            if fields.get('ActiveState') in ('activating', 'deactivating') or (
                    fields.get('ActiveState') == 'active' and fields.get('ExecMainCode') == '0'):
                return
            if fields.get('ExecMainCode') != '1':
                self.block('candidate_preparation_identity_unknown')
                return
            if fields.get('ExecMainStatus') != '0':
                subprocess.run(['systemctl', 'stop', state['prepare_unit']], check=True, capture_output=True, timeout=20)
                lease.release()  # Preparation never dispatched a sandbox.
                result = aggregate(state['candidate'], [], state['expected'], all_tasks=state['all_tasks'],
                                   dataset=state.get('dataset', 'terminal-bench@2.1'), **self.result_policy())
                self.terminal(result, phase='done', reason='candidate_preparation_failed')
                return
            subprocess.run(['systemctl', 'stop', state['prepare_unit']], check=True, capture_output=True, timeout=20)
            from tools.system_acceptance import digest as file_digest
            try:
                self.verified_candidate()
                state['window_helper_sha256'] = file_digest(trusted_path(Path(self.config['window_helper'])))
                state['stale_probe_sha256'] = file_digest(trusted_path(Path(self.config['stale_probe'])))
            except (OSError, ValueError, TimeoutError):
                self.block('candidate_service_artifact_identity_unknown')
                return
            state['phase'] = 'running'
            self.save()
        if not self.observe_dk():
            return
        if not self.observe_envd():
            return
        for index, batch in enumerate(state['batches']):
            if batch['phase'] == 'done':
                continue
            if batch['phase'] == 'new':
                try:
                    self.prepare(batch, index)
                except (OSError, ValueError, TimeoutError):
                    self.block('candidate_service_preparation_identity_unknown')
                    return
                launch(batch)
                batch['phase'] = 'running'
                self.save()
                return
            fields = unit_state(batch['unit'])
            if fields.get('ActiveState') in ('activating', 'deactivating') or (
                    fields.get('ActiveState') == 'active' and fields.get('ExecMainCode') == '0'):
                return
            # A launching unit absent after lost reply is UNKNOWN, not a repeat.
            if fields.get('ExecMainCode') != '1':
                self.block('batch_identity_or_termination_unknown')
                return
            root = Path(batch['root'])
            try:
                if batch['phase'] != 'reclaiming':
                    manifest = self.verified_candidate()
                    service_artifacts.require_report_identity(batch.get('services'), manifest)
                    report = json_file(private_path(root / 'report.json'), limit=4 * 1024 * 1024)
                    service_artifacts.require_service_boundary(report, manifest)
                    assets = self.config['host_assets']
                    from tools.system_acceptance import digest as file_digest
                    result = batch_result(root, candidate=state['candidate'], names=batch['names'],
                        dataset=state.get('dataset', 'terminal-bench@2.1'), source_kind=self.config['source_kind'],
                        oracle_mode=batch.get('oracle_mode', 'original'),
                        proxy_required=self.config.get('source_kind') != 'prepared-ci',
                        expected_fixture_sha256=self.result_policy().get('expected_fixture_sha256'),
                        exit_code=int(fields['ExecMainStatus']), full_task_count=len(state['all_tasks']), expected_hashes={
                            name: assets[self.config[key]] for name, key in
                            (('kernel_sha256', 'kernel'), ('builder_base_sha256', 'rootfs'))},
                        service_manifest=manifest,dk_evidence=state['dk']['result'],
                        expected_run_id=state['id'],
                        expected_candidate_manifest_sha256=file_digest(private_path(Path(state['candidate_manifest']))))
                    batch['result'] = result
                    batch['root_identity'] = [root.stat().st_dev, root.stat().st_ino]
                    batch['phase'] = 'reclaiming'
                    if result['passed'] is False:
                        batch['failed_evidence_retained'] = True
                    self.save()  # Evidence BEFORE reclamation; restart resumes original cleanup.
                if batch['result']['passed'] is False and (
                        batch.get('failed_evidence_retained') is True or root.exists() or root.is_symlink()):
                    # Preserve the original failed task/logs after verified
                    # physical cleanup. Restart rechecks this SAME root and
                    # receipt, never repeats its Create or invents a score.
                    root = private_path(root, directory=True)
                    if [root.stat().st_dev, root.stat().st_ino] != batch['root_identity']:
                        raise ValueError('failed batch evidence root identity changed')
                    from tools.system_acceptance import digest as file_digest
                    for name, field in (('report.json', 'report_sha256'),
                                        ('execution-manifest.json', 'execution_manifest_sha256')):
                        path = private_path(root / name)
                        if path.stat().st_size > 4 * 1024**2 or file_digest(path) != batch['result'][field]:
                            raise ValueError('failed batch original evidence changed')
                    batch['failed_evidence_retained'] = True
                elif batch['result']['passed'] is True:
                    if root.exists():
                        remove_private_tree(root, batch['root_identity'])
                elif batch['result']['passed'] is not False:
                    raise ValueError('batch execution result is unknown')
                # Prior installed code could already have reclaimed a failed
                # root after saving its result. Resume that exact old receipt
                # without claiming evidence retention or rerunning work.
                subprocess.run(['systemctl', 'stop', batch['unit']], check=True, capture_output=True, timeout=20)
                batch['phase'] = 'done'
                self.save()
            except (OSError, ValueError):
                self.block('batch_cleanup_unknown')
                return
            return
        result = aggregate(state['candidate'], [b['result'] for b in state['batches']], state['expected'],
                           all_tasks=state['all_tasks'], dataset=state.get('dataset', 'terminal-bench@2.1'),
                           **self.result_policy())
        if 'envd' in state:
            result['rust_envd'] = state['envd']['result']
        state['result'] = result
        self.save()
        lease.release()  # All batch units and original resources are gone.
        self.terminal(result, phase='done')


def checkout_candidate(config, candidate, source_client=None):
    repository = private_path(config['repository'], directory=True)
    if git('remote', 'get-url', 'origin', cwd=repository) != REPO:
        raise ValueError('candidate repository origin mismatch')
    root = private_path(config['checkout_parent'], directory=True) / candidate
    if not root.exists():
        git('fetch', '--no-tags', 'origin', candidate, cwd=repository,
            source_client=source_client, proxy=config.get('proxy'))
        git('worktree', 'add', '--detach', str(root), candidate, cwd=repository)
        root.chmod(0o700)
    if git('rev-parse', 'HEAD', cwd=root) != candidate or git('status', '--porcelain', cwd=root):
        raise ValueError('immutable candidate worktree mismatch')
    return dict(config, checkout=str(root))


def check_recovery_origin(supervisor, original, new, api, *, previous_test=None):
    """A missing prepare unit never authorizes deleting or re-running the old candidate."""
    from tools.ci_promotion_acceptance import check_runs

    state = supervisor.state
    keys = ('id', 'candidate', 'base', 'prepare_unit', 'check_id')
    if not state:
        raise ValueError('original blocked E2E state is absent')
    expected = {key: state.get(key) for key in keys}
    expected['state_sha256'] = file_digest(private_path(supervisor.path))
    identity = state.get('id', '')
    if re.fullmatch(r'[0-9a-f]{64}', identity) is None:
        raise ValueError('original blocked admission identity invalid')
    intent = private_path(supervisor.root / (identity + '-prepare.json'))
    expected['prepare_intent_sha256'] = file_digest(intent)
    result = state.get('result', {})
    if (original != expected or state.get('phase') != 'blocked'
            or state.get('reason') != 'candidate_preparation_identity_unknown'
            or state.get('check_publish_pending') is not False
            or result.get('candidate') != state['candidate'] or result.get('passed') is not False
            or result.get('tasks') != [] or result.get('executed_task_count') != 0
            or state['candidate'] != (previous_test if previous_test is not None else new.base)
            or state.get('dk') != {'phase': 'new'} or 'envd' in state
            or not state.get('batches')
            or any(batch.get('phase') != 'new' or set(batch) != {'names', 'oracle_mode', 'phase'}
                   for batch in state['batches'])):
        raise ValueError('original published failed preparation or unstarted batches not confirmed')
    prepare_unit = state['prepare_unit']
    if not re.fullmatch(r'sandproof-e2e-prepare-[0-9a-f]{32}\.service', prepare_unit):
        raise ValueError('original prepare unit identity invalid')
    manifest = supervisor.root / (state['id'] + '-candidate-artifacts.json')
    prepared = json_file(intent, limit=4 * 1024 * 1024)
    if (state.get('candidate_manifest') != str(manifest)
            or state['configuration'].get('ci_state_root') != supervisor.config['ci_state_root']
            or prepared != dict(state['configuration'], candidate=state['candidate'],
                                candidate_manifest=str(manifest))):
        raise ValueError('original preparation intent does not match the blocked state')
    failed = [row for row in check_runs(api, state['candidate']) if (
        row.get('id') == state['check_id'] and row.get('name') == state.get('check_name', CHECK_NAME)
        and row.get('head_sha') == state['candidate'] and row.get('external_id') == state['id']
        and (row.get('app') or {}).get('id') == api.app_id)]
    if len(failed) != 1 or failed[0].get('status') != 'completed' or failed[0].get('conclusion') != 'failure':
        raise ValueError('original GitHub failure publication not confirmed')
    return expected['prepare_intent_sha256']


def require_stopped_preparation(unit, ci_root):
    status = subprocess.check_output(['systemctl', 'show', 'sandproof-e2e-supervisor.service',
        '--property=ActiveState', '--value'], text=True, timeout=20)
    if status.strip() != 'inactive':
        raise ValueError('stop the E2E supervisor before rearming its exact next candidate')
    response = subprocess.check_output(['systemctl', 'list-units', '--all', '--plain',
        '--no-legend', '--full', unit], text=True, timeout=20)
    cgroup = Path('/sys/fs/cgroup/system.slice') / unit
    if response.strip() or os.path.lexists(cgroup):
        raise ValueError('original preparation unit or cgroup still exists')
    units = subprocess.check_output(['systemctl', 'list-units', '--all', '--plain',
        '--no-legend', '--state=active,activating,deactivating', 'sandproof-e2e-batch-*.service',
        'sandproof-e2e-prepare-*.service'], text=True, timeout=20)
    if (units.strip() or json_file(private_path(ci_root/'state.json')) != {}
            or any(os.path.lexists(ci_root/name) for name in ('paused', 'exclusive-host'))):
        raise ValueError('E2E work units, host pause, or ordinary runner registry are not empty')


def recovery_ready(candidate, checks, config, source_client):
    candidate.observe(source_client=source_client, proxy=config.get('proxy'))
    return checks.ordinary_receipts(candidate.head, config['ordinary_check_app_id'],
                                    pull=candidate.pull, base=candidate.base) is not None


def check_previous_test_sync(previous, candidate, checkout, source_client, proxy):
    """First main promotion after test merged that exact main without tree changes."""
    if not isinstance(previous, str) or re.fullmatch(r'[0-9a-f]{40}', previous) is None:
        raise ValueError('expected the approved former test commit')
    ref = 'refs/heads/test'
    live = git('ls-remote', REPO, ref, source_client=source_client, proxy=proxy)
    parents = git('show', '-s', '--format=%P', previous, cwd=checkout).split()
    if (live.split() != [previous, ref] or len(parents) != 2 or parents[1] != candidate.base
            or git('rev-parse', previous + '^{tree}', cwd=checkout)
            != git('rev-parse', candidate.base + '^{tree}', cwd=checkout)
            or not is_ancestor(previous, candidate.head, cwd=checkout)):
        raise ValueError('former test must be the live same-tree main sync in the approved source history')


def recover_stopped_preparation(supervisor, approval, source_client):
    """Archive exact old state and save the one approved waiting candidate; launch nothing."""
    from dataclasses import asdict
    from tools.ci_promotion_acceptance import Candidate

    if set(approval) not in ({'original', 'next_promotion'}, {'original', 'next_promotion', 'previous_test'}):
        raise ValueError('exact original state and next promotion approval required')
    config, checks = supervisor.config, supervisor.checks
    new = Candidate(**approval['next_promotion'])
    original = approval['original']
    previous = approval.get('previous_test')
    if 'previous_test' in approval and previous != original['candidate']:
        raise ValueError('approved former test differs from the failed preparation')
    intent_sha = check_recovery_origin(supervisor, original, new, checks.api, previous_test=previous)
    if not recovery_ready(new, checks, config, source_client):
        raise ValueError('approved next promotion has no successful ordinary checks')
    repository = private_path(config['repository'], directory=True)
    if git('remote', 'get-url', 'origin', cwd=repository) != REPO:
        raise ValueError('promotion repository origin mismatch')
    git('fetch', '--no-tags', 'origin', new.refs()[-1], cwd=repository,
        source_client=source_client, proxy=config.get('proxy'))
    prepared = checkout_candidate(config, new.head, source_client)
    checkout = private_path(prepared['checkout'], directory=True)
    new.check_checkout(checkout)
    if not is_ancestor(config['promotion_floor'], new.head, cwd=checkout):
        raise ValueError('approved next promotion predates the installed promotion policy')
    if not recovery_ready(new, checks, config, source_client):
        raise ValueError('approved next promotion changed during recovery')
    ci_root = private_path(config['ci_state_root'], directory=True)
    with admission_guard(ci_root):
        require_stopped_preparation(original['prepare_unit'], ci_root)
        if previous is not None:
            check_previous_test_sync(previous, new, checkout, source_client, config.get('proxy'))
        # The supervisor lock excludes another state writer. A hard link keeps
        # the exact old bytes/inode while begin atomically changes state.json.
        state_file = private_path(supervisor.path)
        old_intent = private_path(supervisor.root / (original['id'] + '-prepare.json'))
        archive = supervisor.root / (original['id'] + '.json')
        if (file_digest(state_file) != original['state_sha256']
                or file_digest(old_intent) != intent_sha):
            raise ValueError('original state or preparation intent changed during recovery')
        if not os.path.lexists(archive):
            os.link(state_file, archive, follow_symlinks=False)
            fd = os.open(supervisor.root, os.O_DIRECTORY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        if file_digest(private_path(archive)) != original['state_sha256']:
            raise ValueError('old failure archive already exists with a different identity')
        supervisor.config = prepared
        supervisor.begin(new.head, new.base, observed_promotion=(new.source, new.target, new.head),
                         recovery=dict(original=original, original_intent_sha256=intent_sha,
                                       next_promotion=asdict(new), previous_test=previous))


HEALED_FAILURES_LIMIT = 64
LIVE_RUNTIME_COMMS = frozenset({'firecracker', 'jailer', 'sandproof-host', 'sandproof-center'})
ORPHAN_VM_NETNS = re.compile(r'^vm-[0-9a-f]+-[0-9]+$')


def active_e2e_work_units():
    output = subprocess.check_output(
        ['systemctl', 'list-units', '--all', '--plain', '--no-legend',
         '--state=active,activating,deactivating',
         'sandproof-e2e-batch-*.service', 'sandproof-e2e-prepare-*.service'],
        text=True, timeout=20,
    )
    return [line.split()[0] for line in output.splitlines() if line.strip()]


def audit_empty_cgroups(parents):
    """Verify every delegated cgroup parent and descendant has zero live PIDs."""
    empty_children = []
    for raw_parent in parents:
        parent = Path(raw_parent)
        if not parent.exists():
            continue
        if parent.is_symlink() or not parent.is_dir():
            return False, 'delegated_cgroup_parent_invalid', []
        for current_str, _dirs, _files in os.walk(parent, topdown=False, followlinks=False):
            current = Path(current_str)
            procs_file = current / 'cgroup.procs'
            try:
                procs = procs_file.read_text(encoding='utf-8').strip()
            except OSError:
                return False, 'cgroup_procs_unreadable', []
            if procs:
                return False, 'live_cgroup_processes_present', []
            if current != parent:
                empty_children.append(current)
    return True, None, empty_children


def live_vm_processes_present(*, proc_root=Path('/proc')):
    """Return True if any Firecracker, jailer, or Sandproof service process is alive."""
    if not proc_root.is_dir():
        return False
    for entry in proc_root.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            comm = (entry / 'comm').read_text(encoding='utf-8').strip()
        except OSError:
            continue
        if comm in LIVE_RUNTIME_COMMS:
            return True
    return False


def healed_failures_path(state_root):
    return private_path(state_root, directory=True) / 'healed-failures.json'


def load_healed_failures(state_root):
    path = healed_failures_path(state_root)
    if not path.exists():
        return []
    rows = json_file(private_path(path), limit=256 * 1024)
    if not isinstance(rows, list):
        return []
    return rows


def is_healed_failure(state_root, candidate, base):
    return any(
        isinstance(row, dict) and row.get('candidate') == candidate and row.get('base') == base
        for row in load_healed_failures(state_root)
    )


def record_healed_failure(state_root, candidate, base, run_id, reason, archive_name):
    rows = [
        row for row in load_healed_failures(state_root)
        if isinstance(row, dict) and not (row.get('candidate') == candidate and row.get('base') == base)
    ]
    rows.append(dict(
        candidate=candidate,
        base=base,
        id=run_id,
        reason=reason,
        archive=archive_name,
        healed_at=int(time.time()),
    ))
    atomic_json(healed_failures_path(state_root), rows[-HEALED_FAILURES_LIMIT:])


def _recorded_units(state):
    units = []
    if isinstance(state.get('prepare_unit'), str):
        units.append(state['prepare_unit'])
    for key in ('dk', 'envd'):
        group = state.get(key)
        if isinstance(group, dict) and isinstance(group.get('unit'), str):
            units.append(group['unit'])
    for batch in state.get('batches') or ():
        if isinstance(batch, dict) and isinstance(batch.get('unit'), str):
            units.append(batch['unit'])
    return units


def safe_heal_blocked(supervisor, *, proc_root=Path('/proc'), netns_root=Path('/run/netns')):
    """Fail-closed self-healing for a blocked E2E supervisor with zero live leaks.

    Refuses to heal unless terminal GitHub publication is already complete, zero
    E2E systemd work units are active, every delegated cgroup tree has empty
    cgroup.procs, and zero Firecracker/jailer/center/host processes are running.
    Archives blocked state.json before releasing this run's HostLease markers.
    """
    state = supervisor.state
    if not state or state.get('phase') != 'blocked':
        return dict(healed=False, reason='not_blocked')
    if state.get('check_publish_pending') is not False:
        return dict(healed=False, reason='terminal_check_publish_pending')
    run_id = state.get('id', '')
    if re.fullmatch(r'[0-9a-f]{64}', run_id) is None:
        return dict(healed=False, reason='blocked_run_identity_invalid')
    try:
        if active_e2e_work_units():
            return dict(healed=False, reason='active_e2e_units_present')
    except (OSError, subprocess.SubprocessError):
        return dict(healed=False, reason='systemd_unit_query_failed')
    cfg = state.get('configuration') or supervisor.config
    parents = [Path(cfg[k]) for k in ('cgroup_parent', 'build_cgroup_parent', 'service_cgroup_parent') if cfg.get(k)]
    ok, cgroup_reason, empty_dirs = audit_empty_cgroups(parents)
    if not ok:
        return dict(healed=False, reason=cgroup_reason)
    if live_vm_processes_present(proc_root=proc_root):
        return dict(healed=False, reason='live_vm_or_service_processes_present')

    removed_cgroups = []
    for child in empty_dirs:
        try:
            os.rmdir(child)
            removed_cgroups.append(str(child))
        except FileNotFoundError:
            continue
        except OSError:
            return dict(healed=False, reason='cgroup_rmdir_failed', path=str(child))

    removed_netns = []
    if netns_root.is_dir():
        for entry in sorted(netns_root.iterdir()):
            if not ORPHAN_VM_NETNS.fullmatch(entry.name):
                continue
            res = subprocess.run(['ip', 'netns', 'delete', entry.name], capture_output=True, text=True, timeout=20)
            if res.returncode == 0 or not entry.exists():
                removed_netns.append(entry.name)
            else:
                return dict(healed=False, reason='netns_delete_failed', netns=entry.name)

    ci_root = cfg.get('ci_state_root') or supervisor.config.get('ci_state_root')
    if ci_root:
        try:
            HostLease(Path(ci_root), run_id).release()
        except (OSError, ValueError):
            return dict(healed=False, reason='host_lease_release_refused')

    stamp = time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())
    archive_name = f'archived-blocked-{run_id}-{stamp}-{uuid.uuid4().hex[:6]}.json'
    archive_path = supervisor.root / archive_name
    state_file = private_path(supervisor.path)
    os.link(state_file, archive_path, follow_symlinks=False)
    fd = os.open(supervisor.root, os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    state_file.unlink()
    fd = os.open(supervisor.root, os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)

    for unit in _recorded_units(state):
        subprocess.run(['systemctl', 'reset-failed', unit], capture_output=True, text=True, timeout=20)

    record_healed_failure(
        supervisor.root,
        state.get('candidate', ''),
        state.get('base', ''),
        run_id,
        state.get('reason'),
        archive_name,
    )
    supervisor.state = None
    return dict(
        healed=True,
        candidate=state.get('candidate'),
        base=state.get('base'),
        id=run_id,
        reason=state.get('reason'),
        archive=str(archive_path),
        removed_cgroups=removed_cgroups,
        removed_netns=removed_netns,
    )


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', type=Path, required=True)
    parser.add_argument('--candidate')
    parser.add_argument('--base')
    parser.add_argument('--follow-promotions', action='store_true',
                           help='reviewed integration promotions to main only')
    parser.add_argument('--recover-stopped-preparation', type=Path,
                        help='operator-approved old failure and exact next promotion; queue only')
    parser.add_argument('--heal-empty-blocked', action='store_true',
                        help='fail-closed one-shot cleanup of a blocked run with zero live VMs/cgroups')
    parser.add_argument('--local-only', action='store_true', help='no GitHub check write; not automatic CI acceptance')
    selected = parser.add_mutually_exclusive_group()
    selected.add_argument('--profile', help='reviewed task profile from the frozen catalog')
    selected.add_argument('--task', action='append', help='exact task name; repeat to select a custom subset')
    parser.add_argument('--batch-size', type=int, help='maximum retained tasks per serial batch')
    args = parser.parse_args()
    if os.geteuid() != 0:
        parser.error('trusted root host only; never run as a GitHub PR job')
    config = json_file(private_path(args.config))
    if args.heal_empty_blocked:
        root = private_path(config['state_root'], directory=True)
        lock = (root / 'supervisor.lock').open('a')
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        supervisor = Supervisor(config, None)
        outcome = safe_heal_blocked(supervisor)
        print(json.dumps(outcome))
        return 0 if outcome.get('healed') else 1
    if args.follow_promotions and (args.profile or args.task or args.batch_size is not None):
        parser.error('automatic selection comes only from the protected host policy')
    if args.recover_stopped_preparation is not None and not args.follow_promotions:
        parser.error('preparation recovery only serves the protected promotion policy')
    if args.profile or args.task or args.batch_size is not None:
        config['selection'] = dict(config['selection'])
        # A one-task diagnostic must never satisfy the default promotion gate.
        config['check_name'] = check_name(config.get('dataset', 'terminal-bench@2.1'),
                                        source_kind=config.get('source_kind')) + ' / diagnostic'
        if args.profile:
            config['selection'].pop('tasks', None)
            config['selection']['profile'] = args.profile
        if args.task:
            config['selection'].pop('profile', None)
            config['selection']['tasks'] = args.task
        if args.batch_size is not None:
            config['selection']['batch_size'] = args.batch_size
    if 'auto_test' in config:
        parser.error('retired test-only observer configuration is not accepted')
    if args.follow_promotions and (args.candidate or args.base or args.local_only
            or config.get('auto_promotions') is not True or not config.get('repository')
            or type(config.get('ordinary_check_app_id')) is not int or config['ordinary_check_app_id'] <= 0
            or re.fullmatch('[0-9a-f]{40}', config.get('promotion_floor', '')) is None):
        parser.error('follow-promotions requires an enabled private repository/floor policy and GitHub checks')
    if not args.follow_promotions and (not args.candidate or not args.base):
        parser.error('manual admission requires candidate and base')
    root = private_path(config['state_root'], directory=True)
    lock = (root / 'supervisor.lock').open('a')
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    checks = None
    source_client = None
    if config.get('repository'):
        source_client = GitHubApp(config['client_id'], Path(os.environ['CREDENTIALS_DIRECTORY']) / 'app-key',
                                 Transport(config['proxy']), config['installation_id'], permissions=SOURCE_PERMISSIONS)
        source_client.verify_installation()
    if not args.local_only:
        api = GitHubApp(config['client_id'], Path(os.environ['CREDENTIALS_DIRECTORY']) / 'app-key',
                        Transport(config['proxy']), config['installation_id'], permissions=CHECK_PERMISSIONS)
        api.verify_installation()
        checks = Checks(api)
    supervisor = Supervisor(config, checks)
    if args.recover_stopped_preparation is not None:
        recover_stopped_preparation(supervisor, json_file(private_path(args.recover_stopped_preparation)),
                                    source_client)
        print(json.dumps({'phase': supervisor.state['phase'], 'candidate': supervisor.state['candidate']}))
        return 0
    observed_refs = None
    pulls_transport = Transport(config.get('proxy'))
    pulls_cache = PullsCache(lambda: pulls_transport('GET', PREFIX + 'pulls?state=open&base=main&per_page=100', None))
    auto_heal = config.get('auto_heal_empty_blocked') is True
    while True:
        try:
            if supervisor.state and supervisor.state.get('check_publish_pending'):
                supervisor.publish_terminal()
            if supervisor.state and supervisor.state['phase'] == 'blocked':
                if args.follow_promotions and auto_heal:
                    heal = safe_heal_blocked(supervisor)
                    print(json.dumps({'event': 'auto_heal_blocked', **heal}), flush=True)
                    if heal.get('healed'):
                        time.sleep(15)
                        continue
                break
            if not supervisor.state or supervisor.state['phase'] == 'done':
                observed_promotion = None
                if args.follow_promotions:
                    heads = promotion_heads(source_client=source_client, proxy=config.get('proxy'))
                    repository = private_path(config['repository'], directory=True)
                    if git('remote', 'get-url', 'origin', cwd=repository) != REPO:
                        raise ValueError('promotion repository origin mismatch')
                    if heads != observed_refs:
                        git('fetch', '--no-tags', 'origin', 'refs/heads/integration',
                            'refs/heads/main', cwd=repository, source_client=source_client, proxy=config.get('proxy'))
                        observed_refs = heads
                    promo_refs = promotion_branch_refs(source_client=source_client, proxy=config.get('proxy'))
                    signature = (heads['integration'], heads['main'], promo_refs)
                    active = heads['integration'] != heads['main']
                    pulls, pulls_fresh = pulls_cache.get(signature, active=active)
                    ancestor = lambda parent, child: is_ancestor(parent, child, cwd=repository)
                    ready = lambda sha, pull, base: checks.ordinary_receipts(
                        sha, config['ordinary_check_app_id'], pull=pull, base=base) is not None
                    proposal = select_promotion(heads, config['promotion_floor'], pulls, ancestor, ready)
                    if proposal is None:
                        time.sleep(15)
                        continue
                    source, target, candidate, base = proposal
                    if auto_heal and is_healed_failure(supervisor.root, candidate, base):
                        time.sleep(15)
                        continue
                    if not pulls_fresh:
                        pulls, _ = pulls_cache.get(signature, active=active, force=True)
                        proposal = select_promotion(heads, config['promotion_floor'], pulls, ancestor, ready)
                        if proposal is None:
                            time.sleep(15)
                            continue
                        source, target, candidate, base = proposal
                        if auto_heal and is_healed_failure(supervisor.root, candidate, base):
                            time.sleep(15)
                            continue
                    observed_promotion = (source, target, candidate)
                else:
                    candidate, base = args.candidate, args.base
                authorize(candidate, approved_commits=config['approved_commits'],
                          observed_promotion=observed_promotion)
                prepared = checkout_candidate(config, candidate, source_client) if config.get('repository') else config
                supervisor.config = prepared
                supervisor.begin(candidate, base, observed_promotion=observed_promotion)
            if supervisor.state['phase'] == 'blocked':
                if args.follow_promotions and auto_heal:
                    heal = safe_heal_blocked(supervisor)
                    print(json.dumps({'event': 'auto_heal_blocked', **heal}), flush=True)
                    if heal.get('healed'):
                        time.sleep(15)
                        continue
                break
            if supervisor.state['phase'] == 'waiting' and supervisor.state.get('operator_recovery'):
                from tools.ci_promotion_acceptance import Candidate
                candidate = Candidate(**supervisor.state['operator_recovery']['next_promotion'])
                if not recovery_ready(candidate, checks, supervisor.config, source_client):
                    time.sleep(15)
                    continue
            supervisor.tick()
            if not args.follow_promotions and supervisor.state['phase'] == 'done':
                break
        except (APIError, subprocess.SubprocessError, OSError, ValueError) as error:
            print('E2E observation pending: ' + type(error).__name__, flush=True)
            if (isinstance(error, APIError) and error.retry_after > 15
                    and (not supervisor.state or supervisor.state['phase'] == 'done')):
                time.sleep(min(300, error.retry_after))
                continue
        time.sleep(15)
    print(json.dumps({k: supervisor.state.get(k) for k in ('candidate', 'phase', 'reason', 'result')}))
    return 0 if supervisor.state['phase'] == 'done' and supervisor.state['result']['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
