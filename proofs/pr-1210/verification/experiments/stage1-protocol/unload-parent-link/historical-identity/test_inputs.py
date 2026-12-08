"""Reject wrong-scope Rust inputs and mixing the two theorem roots."""
import unittest

import check
from preparation import ANCHOR, HERE, RESTRICTED, ROOT, SOURCE, restore, selected


class HistoricalInputs(unittest.TestCase):
    def test_guard_round_trip(self):
        normal = (ROOT/SOURCE).read_bytes()
        wrong = selected(normal, 'same-operation')
        self.assertEqual(wrong.count(RESTRICTED), 1)
        self.assertEqual(restore(wrong, normal), normal)
        for changed in (normal + ANCHOR, normal.replace(ANCHOR, b''), wrong):
            with self.assertRaises(ValueError):
                selected(changed, 'correct')
        with self.assertRaises(ValueError):
            restore(normal, normal)

    def test_same_contract_and_witness(self):
        files = check.capture.sources.origin_files()
        files.update({p.stem: p.read_bytes() for p in HERE.glob('*.lean.in')})
        wrong = check.history.select(files, check.ROOTS['same-operation'])
        self.assertIn('HistoricalCase.lean', wrong)
        self.assertIn('HistoricalSpec.lean', wrong)
        self.assertNotIn('HistoricalPlans.lean', wrong)

    def test_exact_files_and_guard_scope(self):
        capture = check.capture
        reference = capture.sources.origin_files()
        normal = {n: reference[capture.LIB+'/'+n] for n in ('Types.lean', 'Funs.lean')}
        capture.check_generated('correct', normal, normal)
        # Exercise only the comparator here. The wrong proof uses the untouched Aeneas files.
        types = normal['Types.lean'].replace(b'56:25-56:53', b'57:25-57:53')
        head, body, tail = capture.split_reader(normal['Funs.lean'])
        head = head.replace(b'56:25-56:53', b'57:25-57:53').replace(b'18:0-59:1', b'18:0-60:1')
        functions = head + capture.ID_GUARD + b'\n' + body + tail
        candidate = {'Types.lean': types, 'Funs.lean': functions}
        capture.check_generated('same-operation', candidate, normal)
        for label, bad in {
            'unchanged reader': normal,
            'missing functions': {'Types.lean': types},
            'old closure span': dict(candidate, **{'Types.lean': normal['Types.lean']}),
            'changed types': dict(candidate, **{'Types.lean': types + b'new declaration'}),
            'missing early return': dict(candidate, **{'Funs.lean': functions.replace(capture.ID_GUARD, b'other guard')}),
            'changed signature': dict(candidate, **{'Funs.lean': functions.replace(capture.DECL, capture.DECL + b'new parameter')}),
            'changed sibling': dict(candidate, **{'Funs.lean': functions + b'changed sibling'}),
        }.items():
            with self.subTest(label=label), self.assertRaises(ValueError):
                capture.check_generated('same-operation', bad, normal)
        with self.assertRaises(ValueError):
            capture.check_generated('correct', candidate, normal)

    def test_shifted_source_mapping(self):
        capture = check.capture
        src = (ROOT/SOURCE).read_bytes()
        for variant, offset in [('correct', 0), ('same-operation', 1)]:
            lean_reader = 'SandproofSourceOriginRust.controller.lifecycle_inbox.source_work.full.continuation.historical_identity'
            row = dict(is_local=True, is_opaque=False, lean_file=capture.LIB+'/Funs.lean', lean_name=lean_reader,
                       rust_name=capture.READER, source=dict(file=str(SOURCE), begin_line=18, end_line=59+offset))
            closure = dict(is_local=True, lean_name=lean_reader+'.closure', rust_name=capture.READER+'::{closure}', lean_file=capture.LIB+'/Types.lean',
                           source=dict(file=str(SOURCE), begin_line=56+offset, end_line=56+offset))
            mapping = dict(types=[closure], functions=[row])
            rust = selected(src, variant)
            capture.check_locations(mapping, rust, variant)
            for bad in (dict(mapping, types=[]), dict(mapping, functions=[row, row]),
                        dict(mapping, functions=[dict(row, is_opaque=True)]),
                        dict(mapping, types=[dict(closure, lean_name=lean_reader)]),
                        dict(mapping, types=[dict(closure, source=row['source'])])):
                with self.assertRaises(ValueError):
                    capture.check_locations(bad, rust, variant)
            with self.assertRaises(ValueError):
                capture.check_locations(mapping, rust.replace(b'r.operation == operation', b'false'), variant)


if __name__ == '__main__':
    unittest.main()
