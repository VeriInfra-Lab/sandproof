"""Compile and run the real readiness classifier and its single-decision controls."""
import argparse
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'ready-transaction'))
from check_native import once, run_variant

MODULE = 'proof_ready_classifier'
PREFIX = 'controller::lifecycle_inbox::readiness::snapshot::' + MODULE + '::'
TESTS = (
    'refusal_precedes_full_equality', 'renewal_deadline_must_be_present_and_equal_on_the_target_incarnation',
    'resolved_unload_requires_the_full_latest_execution', 'selected_create_with_capacity_refusal',
    'selected_renew_without_native_snapshot', 'selected_resolved_unload_compares_the_origin_key',
)
ASSERT_EQ = "assertion `left == right` failed: "
CONTROLS = {
    'prefer-equality': {
        TESTS[0]: ASSERT_EQ + 'refusal must take precedence over complete intent equality',
        TESTS[3]: ASSERT_EQ + 'selected Create must return its stored refusal',
    },
    'different-deadline': {
        TESTS[1]: ASSERT_EQ + 'the applied native deadline for this incarnation must qualify',
        TESTS[4]: ASSERT_EQ + 'selected Renew with an applied deadline requires a matching native deadline',
    },
    'version-only-origin': {
        TESTS[2]: ASSERT_EQ + 'the origin must match the full intent at equal accepted version',
        TESTS[5]: ASSERT_EQ + 'selected resolved Unload must compare the complete historical intent',
    },
}
WITNESSES = {
    'prefer-equality': (TESTS[3], 'Refused { reason: Capacity }'),
    'different-deadline': (TESTS[4], 'NotCurrent'),
    'version-only-origin': (TESTS[5], 'NotCurrent'),
}


def check_witness(log, variant):
    name, wanted = WITNESSES[variant]
    marker = f'---- {PREFIX}{name} stdout ----'
    lines = log.splitlines()
    if lines.count(marker) != 1:
        raise ValueError('missing or repeated witness output: ' + name)
    start = lines.index(marker) + 1
    end = next(i for i in range(start, len(lines)) if lines[i].startswith('---- ') or lines[i] == 'failures:')
    expected = [CONTROLS[variant][name], '  left: Pending(NoLocalMapping)', ' right: ' + wanted]
    if sum(lines[i:i+3] == expected for i in range(start, end - 2)) != 1:
        raise ValueError('missing exact wrong and expected readiness in ' + name)


def mutate(source, name):
    if name == 'correct':
        return source
    start = source.index('fn base_snapshot_readiness(')
    end = source.index('pub(in crate::controller) fn base_snapshot(', start)
    before, after = {
        'prefer-equality': ('if let Some(reason) = session.refusal {',
                            'if let Some(reason) = session.refusal.filter(|_| current_request != intent) {'),
        'different-deadline': ('== native\n                        .as_ref()', '!= native\n                        .as_ref()'),
        'version-only-origin': ('entry.intent == *intent', 'entry.intent.accepted_version == intent.accepted_version'),
    }[name]
    return source[:start] + once(source[start:end], before, after) + source[end:]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('variant', choices=['correct', *CONTROLS])
    args = parser.parse_args()
    run_variant(args.output, args.variant, Path(__file__).resolve(), 'native-classifier.rs.in',
                MODULE, PREFIX, TESTS, CONTROLS, mutate)
    if args.variant in WITNESSES:
        check_witness((args.output / 'test.log').read_text(), args.variant)


if __name__ == '__main__':
    main()
