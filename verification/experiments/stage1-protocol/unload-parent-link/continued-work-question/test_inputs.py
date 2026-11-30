"""Check that source and log controls isolate the recovered operation."""
from pathlib import Path
import json
import tempfile
import unittest

import native
import replay_pair
from work_input import CTOR_SOURCE, LOCAL_KEY, ORIGINAL, RECEIPT_FIELD, ROOT, SOURCE, SWAPPED, local_key, swap_receipt


class WorkInputs(unittest.TestCase):
    def test_mutation_is_restricted_to_the_real_constructor(self):
        original = (ROOT/SOURCE).read_bytes()
        wrong = local_key(original)
        self.assertEqual(wrong.replace(LOCAL_KEY, ORIGINAL), original)
        for src in (wrong, original + ORIGINAL, original + LOCAL_KEY):
            with self.assertRaises(ValueError):
                local_key(src)

    def test_receipt_mutation_has_exactly_one_matching_field(self):
        src = (ROOT/CTOR_SOURCE).read_bytes()
        changed = swap_receipt(src)
        self.assertEqual(changed.replace(SWAPPED, RECEIPT_FIELD), src)
        for invalid in (changed, src + RECEIPT_FIELD, src + SWAPPED):
            with self.assertRaises(ValueError):
                swap_receipt(invalid)

    def test_exchanged_bindings_keep_the_same_end(self):
        zeros, ones = [json.dumps([n] * 32) for n in (0, 1)]

        def log(w1, e1, end1, w2, e2, end2):
            def receipt(w, e, end):
                return 'CaptureWorkEndReceipt { work_binding: ' + w + ', end_binding: ' + e + ', end: ' + end + ' }'
            return ('  left: ' + receipt(w1, e1, end1) + '\n right: ' + receipt(w2, e2, end2)
                    + '\n    ' + native.READ + '\nFAILED. 0 passed; 1 failed;')
        native.check_swapped(log(ones, zeros, 'Returned(x)', zeros, ones, 'Returned(x)'))
        for invalid in (log(zeros, zeros, 'x', zeros, zeros, 'x'), log(ones, zeros, 'a', zeros, ones, 'b'),
                        log('[1]', zeros, 'x', zeros, '[1]', 'x'), 'compile failed'):
            with self.assertRaises(ValueError):
                native.check_swapped(invalid)

    def test_pair_rejects_an_unchanged_body_and_an_unrelated_edit(self):
        # This tests only the declaration-range validator.
        with tempfile.TemporaryDirectory() as tmp:
            a, b = [Path(tmp)/label for label in ('original', 'local-key')]
            module = Path(replay_pair.LIB)/'Funs.lean'
            for path in (a, b):
                (path/module).parent.mkdir(parents=True)
            start = b'def controller.lifecycle_inbox.source_work.full.continuation.work\n'
            tail = b'\n/-- sibling -/\ndef sibling := true\n'
            (a/module).write_bytes(start + b'  := x' + tail)
            (b/module).write_bytes((a/module).read_bytes())
            with self.assertRaisesRegex(ValueError, 'single changed'):
                replay_pair.compare_outputs(a, b)
            (b/module).write_bytes(start + b'  := y' + tail)
            replay_pair.compare_outputs(a, b)
            (b/module).write_bytes((b/module).read_bytes().replace(b'true', b'false'))
            with self.assertRaisesRegex(ValueError, 'outside'):
                replay_pair.compare_outputs(a, b)

    def test_both_returned_identities_must_differ_only_in_operation(self):
        def identity(op, generation):
            return (f'Some(OriginalContinueIdentity {{ key: OperationKey {{ sandbox: SandboxId(1), '
                    f'operation: OperationId({op}) }}, epoch: 4, generation: {generation}, vm: VmId(1) }})')
        def log(left):
            return ('the question must retain the recovered Pause operation and plan\n  left: ' + left +
                    '\n right: ' + identity(4, 2) + '\n    ' + native.READ + '\nFAILED. 0 passed; 1 failed;')
        native.check_output(log(identity(3, 2)), 'local-key')
        for rejected in (log('None'), log(identity(4, 2)), log(identity(3, 3)), 'compilation failed'):
            with self.assertRaises(ValueError):
                native.check_output(rejected, 'local-key')


if __name__ == '__main__':
    unittest.main()
