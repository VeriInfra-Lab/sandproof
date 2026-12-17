"""Run one historical Fork whose caller abandons the original HTTP reply."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()
import time

from _training_checkpoint_stores import fingerprint
from lifecycle_unload_runtime import original_json
from training_checkpoint_acceptance import require


def abandon_fork_reply(routes, request, stores):
    key = routes.key(request)
    require(request['action']['kind'] == 'fork'
            and request['action']['source']['kind'] == 'checkpoint',
            'original historical Fork request required')
    require(not stores.matching(key), 'original Fork key already exists before initial submission')

    def observe_admission():
        view = routes.wait(request, awaiting_acceptance=True, until_accepted=True)
        [row] = stores.matching(key)
        plan = row['plan']
        require(plan['operation'] == key and plan['request'] == request and plan['host'] == stores.node,
                'published key is not the original persisted Fork plan')
        return dict(public_state=view['outcome']['state'], redis=stores.last_read,
                    plan_sha256=fingerprint(plan), observed_monotonic_ns=time.monotonic_ns())

    started = time.monotonic_ns()
    admitted = routes.submit_without_reply(request, before_close=observe_admission)
    return dict(initial_posts=1, response_read=False, started_monotonic_ns=started,
                closed_monotonic_ns=time.monotonic_ns(), **admitted)


def verify_replay(stores, output, key, request, view, checkpoint, manifest, count, original, *, label='effect'):
    submission = original_json(output / (label + '-submission.json'), 65536)
    loss = submission['reply_loss']
    center = stores.center(key, request, view)
    host = stores.read_work(checkpoint, manifest, key, count)
    require(submission['key'] == key and submission['state'] == 'reply-abandoned'
            and submission['status'] is None and loss['initial_posts'] == 1
            and loss['response_read'] is False
            and loss['started_monotonic_ns'] <= loss['observed_monotonic_ns'] <= loss['closed_monotonic_ns']
            and center == original['redis'] and center['plan_sha256'] == loss['plan_sha256']
            and host == original['host'],
            'same-key replay changed the admitted Fork plan or host work')
    return dict(key=key, reply_loss=loss, terminal_state=view['outcome']['state'],
                center=center, host=host, same_request_replayed=True, changed_request_status=409)


if __name__ == '__main__':
    from training_checkpoint_gate_b import main

    raise SystemExit(main(fork_reply_loss_only=True))
