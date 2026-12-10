#!/usr/bin/env python3
"""Fail-closed PR fast-path evaluator for integration sdk-contract and harbor-inputs jobs.

Only eligible for same-repository pull_request events targeting `integration`.
Never skips on `main`, `merge_group`, `push`, `workflow_dispatch`, forks, or API errors.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
from typing import Any, Callable
import urllib.error
import urllib.parse
import urllib.request

REPOSITORY = 'VeriInfra-Lab/sandproof'
ACTIONS_APP_ID = 15368
MAX_FILE_PAGES = 3
PER_PAGE = 100
CONTRACT_TESTED_DOCS = frozenset({'docs/testing-plan.md'})
EXACT_PROOF_ROOT_FILES = frozenset({
    'SandboxModel.lean',
    'lean-toolchain',
    'lakefile.toml',
    'lake-manifest.json',
    'qedup.toml',
})
SAFE_PREFIXES = (
    'docs/',
    'SandboxModel/',
    'proofs/',
    'verification/',
)
JOB_CHECK_NAMES = {
    'sdk-contract': ('sdk-contract', 'Function CI / sdk-contract'),
    'harbor-inputs': ('harbor-inputs', 'Function CI / harbor-inputs'),
}


def is_fastpath_safe_path(path: str) -> bool:
    """Return True iff changing `path` cannot affect Rust/SDK/Harbor contracts."""
    if not path or path.startswith('/') or '..' in path.split('/'):
        return False
    if path in CONTRACT_TESTED_DOCS:
        return False
    if path in EXACT_PROOF_ROOT_FILES:
        return True
    if '/' not in path and path.startswith('lake-') and path.endswith('.toml'):
        return True
    if path.endswith('.md'):
        return True
    return any(path.startswith(prefix) for prefix in SAFE_PREFIXES)


def github_get_json(url: str, token: str, timeout: int = 15) -> Any:
    headers = {
        'Accept': 'application/vnd.github+json',
        'User-Agent': 'sandproof-ci-fastpath',
        'X-GitHub-Api-Version': '2022-11-28',
    }
    if token:
        headers['Authorization'] = f'Bearer {token}'
    request = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read().decode('utf-8'))


def fetch_pr_files(
    repo: str,
    pr_number: int,
    token: str,
    fetcher: Callable[[str, str], Any] = github_get_json,
) -> list[dict[str, Any]] | None:
    collected: list[dict[str, Any]] = []
    for page in range(1, MAX_FILE_PAGES + 1):
        url = (
            f'https://api.github.com/repos/{repo}/pulls/{pr_number}/files'
            f'?per_page={PER_PAGE}&page={page}'
        )
        batch = fetcher(url, token)
        if not isinstance(batch, list):
            return None
        collected.extend(batch)
        if len(batch) < PER_PAGE:
            return collected
    # Fail closed if PR touches >= 300 files (could be truncated).
    return None


def has_prior_success_check(
    repo: str,
    head_sha: str,
    job: str,
    token: str,
    fetcher: Callable[[str, str], Any] = github_get_json,
) -> bool:
    accepted_names = JOB_CHECK_NAMES.get(job, (job,))
    query = urllib.parse.urlencode({'per_page': str(PER_PAGE)})
    url = f'https://api.github.com/repos/{repo}/commits/{head_sha}/check-runs?{query}'
    payload = fetcher(url, token)
    if not isinstance(payload, dict):
        return False
    runs = payload.get('check_runs')
    if not isinstance(runs, list):
        return False
    for run in runs:
        if not isinstance(run, dict):
            continue
        app = run.get('app') or {}
        if app.get('id') != ACTIONS_APP_ID:
            continue
        if run.get('name') not in accepted_names:
            continue
        if run.get('head_sha') != head_sha:
            continue
        if run.get('status') == 'completed' and run.get('conclusion') == 'success':
            return True
    return False


def evaluate(
    event_name: str,
    event: dict[str, Any],
    job: str,
    token: str,
    fetcher: Callable[[str, str], Any] = github_get_json,
) -> tuple[bool, str]:
    """Return (skip, reason). Always fail-closed (False, reason) on ambiguity."""
    if event_name != 'pull_request':
        return False, f'event={event_name}'

    pr = event.get('pull_request')
    if not isinstance(pr, dict):
        return False, 'missing-pull-request'

    base = pr.get('base') or {}
    head = pr.get('head') or {}
    base_ref = base.get('ref')
    base_repo = (base.get('repo') or {}).get('full_name')
    head_repo = (head.get('repo') or {}).get('full_name')

    if base_ref != 'integration':
        return False, f'base-ref={base_ref}'
    if base_repo != REPOSITORY or head_repo != REPOSITORY:
        return False, 'external-or-unexpected-repo'

    pr_number = pr.get('number')
    head_sha = head.get('sha')
    if not isinstance(pr_number, int) or not isinstance(head_sha, str) or len(head_sha) != 40:
        return False, 'invalid-pr-identity'

    # 1. Pure docs / pure proof file-list fast-path.
    try:
        files = fetch_pr_files(REPOSITORY, pr_number, token, fetcher=fetcher)
    except (OSError, urllib.error.URLError, ValueError, json.JSONDecodeError) as exc:
        files = None
        api_err = type(exc).__name__
    else:
        api_err = ''

    if files:
        all_safe = True
        for entry in files:
            if not isinstance(entry, dict):
                all_safe = False
                break
            filename = entry.get('filename')
            previous = entry.get('previous_filename')
            if not isinstance(filename, str) or not is_fastpath_safe_path(filename):
                all_safe = False
                break
            if previous is not None and (
                not isinstance(previous, str) or not is_fastpath_safe_path(previous)
            ):
                all_safe = False
                break
        if all_safe:
            return True, f'pure-docs-or-proofs ({len(files)} files)'

    # 2. Metadata-only PR edit reuse (title/body edit without base or head change).
    if event.get('action') == 'edited':
        changes = event.get('changes')
        if isinstance(changes, dict) and changes and set(changes.keys()).issubset({'title', 'body'}):
            try:
                if has_prior_success_check(REPOSITORY, head_sha, job, token, fetcher=fetcher):
                    return True, f'edited-metadata-reuse ({head_sha[:12]})'
            except (OSError, urllib.error.URLError, ValueError, json.JSONDecodeError):
                pass

    if api_err:
        return False, f'api-error-fail-closed ({api_err})'
    return False, 'code-or-contract-paths-changed'


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description='Evaluate PR fast-path eligibility')
    parser.add_argument('--event', required=True, type=Path)
    parser.add_argument('--job', required=True, choices=sorted(JOB_CHECK_NAMES))
    parser.add_argument('--output', type=Path)
    args = parser.parse_args(argv)

    event_name = os.environ.get('GITHUB_EVENT_NAME', '')
    token = os.environ.get('GH_TOKEN', '')
    try:
        event = json.loads(args.event.read_text(encoding='utf-8'))
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        skip, reason = False, f'event-read-error ({type(exc).__name__})'
    else:
        skip, reason = evaluate(event_name, event, args.job, token)

    skip_text = 'true' if skip else 'false'
    if args.output is not None:
        with args.output.open('a', encoding='utf-8') as handle:
            handle.write(f'skip={skip_text}\n')
            handle.write(f'reason={reason}\n')
    print(f'[ci-fastpath] job={args.job} skip={skip_text} reason={reason}')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
