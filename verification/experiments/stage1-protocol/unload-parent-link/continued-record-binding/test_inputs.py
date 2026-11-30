"""Input, receipt and scope-isolation regressions. Compiler outputs are checked by check.py."""
import copy
from pathlib import Path
import tempfile
import unittest

import check
from binding_capture import RETAINED, REPLACED, read_generated, selection
from binding_mutation import HERE, IGNORE_OPERATION, ORIGINAL, ROOT, SOURCE, ignore_operation
native = check.load("binding_native_probe", HERE/"native.py")


class Inputs(unittest.TestCase):
    def test_rust_mutation_changes_only_the_operation(self):
        before = (ROOT/SOURCE).read_bytes()
        after = ignore_operation(before)
        self.assertEqual(after.replace(IGNORE_OPERATION, ORIGINAL), before)
        for bad in (after, before + ORIGINAL, before + IGNORE_OPERATION):
            with self.assertRaises(ValueError):
                ignore_operation(bad)

    def test_comparator_includes_the_operation(self):
        path = ROOT/'verification/aeneas/stage1-protocol/source-work-match/correct/SandproofSourceWorkMatch/Funs.lean'
        data = path.read_bytes()
        body = check.exact_comparator(data)
        self.assertIn(b'.operation', body)
        check.check_comparator(data, data)
        with self.assertRaisesRegex(ValueError, 'provider differs'):
            check.check_comparator(data, data.replace(body, body.replace(b'.operation', b'.sandbox')))
        for invalid in (b'', data + data):
            with self.assertRaises(ValueError):
                check.exact_comparator(invalid)

    def test_raw_reader_requires_changed_caller_and_unchanged_siblings(self):
        cfg = selection.profile()
        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            lib = directory/selection.LIB
            lib.mkdir()
            (directory/'translation.json').write_bytes(b'{}')
            for name in cfg['original_lean']:
                (lib/name).write_bytes((selection.sources.READER/'extraction'/name).read_bytes())
            path = lib/'Funs.lean'
            original = path.read_bytes()
            self.assertEqual(read_generated(directory, 'original', cfg), original)
            with self.assertRaisesRegex(ValueError, 'changed complete'):
                read_generated(directory, 'ignore-operation', cfg)
            # Recreate only the two observed differences in this byte-range test.
            types = lib/'TypesExternal_Template.lean'
            blocks = types.read_bytes().split(b'\n\n')
            index = next(i for i, b in enumerate(blocks) if b.startswith(b'/-- [sandbox_controller_core::ids::SandboxId]'))
            sandbox, tenant, operation = blocks[index:index+3]
            def ordered(ids):
                return b'\n\n'.join(blocks[:index] + ids + blocks[index+3:])
            valid = ordered([operation, sandbox, tenant])
            types.write_bytes(valid)
            wrong = original.replace(RETAINED, REPLACED)
            path.write_bytes(wrong)
            self.assertEqual(read_generated(directory, 'ignore-operation', cfg), wrong)
            for invalid in (ordered([operation, tenant, sandbox]), ordered([operation, operation, tenant]),
                            valid.replace(b'axiom sandbox_controller_core.ids.OperationId : Type',
                                          b'axiom sandbox_controller_core.ids.OperationId : Bool')):
                types.write_bytes(invalid)
                with self.assertRaisesRegex(ValueError, 'external ID'):
                    read_generated(directory, 'ignore-operation', cfg)
            types.write_bytes(valid)
            path.write_bytes(wrong.replace(REPLACED, REPLACED.replace(b'with operation', b'with owner')))
            with self.assertRaisesRegex(ValueError, 'operation substitution'):
                read_generated(directory, 'ignore-operation', cfg)
            path.write_bytes(wrong + b'\n-- changed sibling')
            with self.assertRaisesRegex(ValueError, 'outside'):
                read_generated(directory, 'ignore-operation', cfg)
            (lib/'Extra.lean').touch()
            with self.assertRaisesRegex(ValueError, 'file set'):
                read_generated(directory, 'ignore-operation', cfg)

    def test_compile_failure_cannot_substitute_for_the_business_assertion(self):
        with self.assertRaisesRegex(ValueError, 'expected local-binding assertion'):
            native.check_assertion('error: could not compile; exit code 101', 'ignore-operation')
        with self.assertRaisesRegex(ValueError, 'missing a local-binding'):
            native.read_logs({'commands': []}, None)

    def test_native_receipt_requires_three_matching_sources_and_results(self):
        formal = dict(original='11'*32, **{'ignore-operation': '22'*32})
        rows = {label: dict(rust=formal.get(label, formal['original']),
                            exit_code=(101 if label == 'ignore-operation' else 0),
                            binary=('aa' if label == 'ignore-operation' else 'bb')*32)
                for label in native.VARIANTS}
        record = dict(complete=True, test=native.TEST, fragment=native.digest(HERE/'native.rs.in'), variants=rows)
        native.validate(record, formal)
        for label, field, invalid in [('original','exit_code',101), ('ignore-operation','binary', 'bb'*32),
                                      ('restored','rust',formal['ignore-operation'])]:
            bad = copy.deepcopy(record)
            bad['variants'][label][field] = invalid
            with self.assertRaises(ValueError):
                native.validate(bad, formal)
        for bad in (dict(record, complete=False), dict(record, variants={'original': rows['original']})):
            with self.assertRaises(ValueError):
                native.validate(bad, formal)


if __name__ == '__main__':
    unittest.main()
