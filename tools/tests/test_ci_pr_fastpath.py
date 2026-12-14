from __future__ import annotations

import unittest

from tools import ci_pr_fastpath as fp

SHA = 'a' * 40


def pr_event(
    *,
    base_ref: str = 'integration',
    action: str = 'synchronize',
    head_repo: str = fp.REPOSITORY,
    base_repo: str = fp.REPOSITORY,
    changes: dict | None = None,
) -> dict:
    event = {
        'action': action,
        'pull_request': {
            'number': 1257,
            'base': {'ref': base_ref, 'repo': {'full_name': base_repo}},
            'head': {'ref': 'docs/1-test', 'sha': SHA, 'repo': {'full_name': head_repo}},
        },
    }
    if changes is not None:
        event['changes'] = changes
    return event


class CiPrFastpathTests(unittest.TestCase):
    def test_pure_docs_and_proof_paths_skip_on_integration_pr(self):
        files = [
            {'filename': 'README.md'},
            {'filename': 'docs/proof-coverage.md'},
            {'filename': 'proofs/Models/LifecycleKernel.lean'},
            {'filename': 'SandboxModel/BranchCheckpoint/HistoricalFork.lean'},
            {'filename': 'verification/README.zh-CN.md'},
            {'filename': 'qedup.toml'},
            {'filename': 'lake-first-chain.toml'},
        ]
        skip, reason = fp.evaluate(
            'pull_request', pr_event(), 'sdk-contract', 'tok',
            fetcher=lambda url, tok: files,
        )
        self.assertTrue(skip)
        self.assertIn('pure-docs-or-proofs', reason)

    def test_testing_plan_doc_never_skips_compat_matrix(self):
        files = [{'filename': 'docs/testing-plan.md'}]
        skip, _ = fp.evaluate(
            'pull_request', pr_event(), 'sdk-contract', 'tok',
            fetcher=lambda url, tok: files,
        )
        self.assertFalse(skip)

    def test_rust_or_workflow_change_never_skips(self):
        for changed in (
            'crates/host/controller/core/src/transition.rs',
            '.github/workflows/function-ci.yml',
            'scripts/check-compat.sh',
            'tools/check_docs.py',
        ):
            skip, _ = fp.evaluate(
                'pull_request', pr_event(), 'sdk-contract', 'tok',
                fetcher=lambda url, tok, p=changed: [{'filename': p}],
            )
            self.assertFalse(skip, changed)

    def test_rename_from_code_to_doc_does_not_skip(self):
        files = [{'filename': 'docs/notes.md', 'previous_filename': 'tools/check_docs.py'}]
        skip, _ = fp.evaluate(
            'pull_request', pr_event(), 'harbor-inputs', 'tok',
            fetcher=lambda url, tok: files,
        )
        self.assertFalse(skip)

    def test_main_promotion_and_merge_group_never_skip(self):
        files = [{'filename': 'README.md'}]
        for ev_name, base_ref in (
            ('pull_request', 'main'),
            ('merge_group', 'integration'),
            ('push', 'integration'),
            ('workflow_dispatch', 'integration'),
        ):
            skip, _ = fp.evaluate(
                ev_name, pr_event(base_ref=base_ref), 'sdk-contract', 'tok',
                fetcher=lambda url, tok: files,
            )
            self.assertFalse(skip, (ev_name, base_ref))

    def test_fork_pr_never_skips(self):
        skip, _ = fp.evaluate(
            'pull_request',
            pr_event(head_repo='someone/sandproof'),
            'sdk-contract',
            'tok',
            fetcher=lambda url, tok: [{'filename': 'README.md'}],
        )
        self.assertFalse(skip)

    def test_api_failure_fails_closed(self):
        def boom(url, tok):
            raise OSError('network down')

        skip, reason = fp.evaluate('pull_request', pr_event(), 'sdk-contract', 'tok', fetcher=boom)
        self.assertFalse(skip)
        self.assertIn('api-error-fail-closed', reason)

    def test_edited_metadata_only_reuses_exact_actions_success(self):
        def fake_fetch(url, tok):
            if '/files' in url:
                return [{'filename': 'crates/host/controller/core/src/lib.rs'}]
            return {
                'check_runs': [{
                    'name': 'sdk-contract',
                    'head_sha': SHA,
                    'status': 'completed',
                    'conclusion': 'success',
                    'app': {'id': fp.ACTIONS_APP_ID},
                }]
            }

        skip, reason = fp.evaluate(
            'pull_request',
            pr_event(action='edited', changes={'body': {'from': 'old'}}),
            'sdk-contract',
            'tok',
            fetcher=fake_fetch,
        )
        self.assertTrue(skip)
        self.assertIn('edited-metadata-reuse', reason)

        # Base-branch edit must NOT reuse prior check.
        skip_base, _ = fp.evaluate(
            'pull_request',
            pr_event(action='edited', changes={'base': {'ref': {'from': 'other'}}}),
            'sdk-contract',
            'tok',
            fetcher=fake_fetch,
        )
        self.assertFalse(skip_base)


if __name__ == '__main__':
    unittest.main()
