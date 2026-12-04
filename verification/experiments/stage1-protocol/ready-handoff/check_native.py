"""Run the fifteen Ready and Unload SQLite regressions on the reviewed test tree."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import subprocess

from prepare import NATIVE_TREE, git

PREFIX = 'controller::lifecycle_inbox::'
QUERY = 'source_work::tests::continued_exit::before_admission_query::'
GROUPS = {
    'readiness::tests::': (
        'another_session_progress_during_observation_does_not_invalidate_the_original_session',
        'current_ready_is_read_only_and_preserves_original_lifetime_on_replay_and_restart',
        'original_create_success_stays_historical_after_unload_without_current_ready',
        'proof_base_snapshot_revision_error_precedes_allocator_cursor',
        'proof_selected_row_revision_changes_the_returned_candidate',
        'sql_only_lifetime_change_and_later_intent_invalidate_old_observation_basis',
    ),
    'refusal::tests::': ('refused_create_stays_queryable_through_exact_destroy_confirmation_and_close',),
    'source_work::tests::': ('completed_resume_readiness_requires_all_original_fresh_startup_probes',),
    QUERY: (
        'before_admission_query_matches_the_whole_intent_and_returns_the_create',
        'before_admission_query_reports_world_and_missing_inbox_before_bad_envelope',
        'before_admission_query_returns_the_latest_resume_only_while_current',
        'before_admission_query_skips_a_current_after_capture_result',
    ),
    QUERY+'commit_gate::': (
        'coordinator_stops_before_observation_on_none_and_late_query_failure',
        'full_intent_conflict_precedes_final_identity_commit_and_observation',
        'query_propagates_final_identity_and_commit_errors_for_both_outcomes',
    ),
}


def source(root):
    head, tree = git(root, 'rev-parse', 'HEAD', 'HEAD^{tree}').decode().splitlines()
    if tree != NATIVE_TREE or git(root, 'status', '--porcelain'):
        raise ValueError('expected the clean native checkout from prepare.py')
    return dict(commit=head, tree=tree)


def check(root, output):
    if output.is_relative_to(root):
        raise ValueError('keep evidence outside the native checkout')
    identity = source(root)
    output.mkdir(mode=0o700)
    cases = [PREFIX+group+name for group, names in GROUPS.items() for name in names]
    command = ['cargo', 'test', '--locked', '--offline', '--target-dir', str(output/'target'),
               '-p', 'sandproof-controller-service', '--features', 'rusqlite/hooks', '--lib',
               '--', '--exact', '--test-threads=1', *cases]
    env = dict(os.environ, CARGO_BUILD_BUILD_DIR=str(output/'build'), CARGO_INCREMENTAL='0')
    with (output/'test.log').open('xb') as log, (output/'cargo.log').open('xb') as err:
        subprocess.run(command, cwd=root, env=env, stdout=log, stderr=err, check=True)
    lines = (output/'test.log').read_text()
    passed = re.findall(r'^test (.+) \.\.\. ok$', lines, re.M)
    if Counter(passed) != Counter(cases) or not re.search(
            rf'^test result: ok\. {len(cases)} passed; 0 failed; 0 ignored;', lines, re.M):
        raise ValueError('the test binary did not pass each selected case exactly once')
    if source(root) != identity:
        raise ValueError('source changed during the test run')
    (output/'selected-tests.json').write_text(json.dumps(
        dict(source=identity, command=command, passed=passed), indent=2)+'\n')
    print(f'{len(passed)} selected SQLite tests passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('native', type=Path)
    parser.add_argument('output', type=Path, help='new evidence directory outside the checkout')
    args = parser.parse_args()
    check(args.native.resolve(), args.output.resolve())
