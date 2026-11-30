"""Regression tests for the Rust mutation and the checked projection installation."""
import unittest

import capture
from preparation import AFTER, BEFORE, ROOT, SOURCE, selected, restore
from projection import MARKER, check_function_mapping, key_body, render_key


class Inputs(unittest.TestCase):
    def test_mutation_changes_only_loop_entry_and_restores(self):
        source = (ROOT/SOURCE).read_bytes()
        changed = selected(source, 'skip-first')
        self.assertEqual(changed.replace(AFTER, BEFORE), source)
        self.assertEqual(restore(changed, source), selected(source, 'original'))
        for data in (source + BEFORE, changed, source + AFTER):
            with self.assertRaises(ValueError):
                selected(data, 'skip-first')
        with self.assertRaises(ValueError):
            restore(source, source)

    def test_project_contains_both_unmodified_loop_bodies(self):
        original = (capture.sources.READER/'extraction/Funs.lean').read_bytes()
        installed = capture.sources.reader_files()[capture.LIB+'/Funs.lean']
        self.assertEqual(capture.install_caller(installed, original), installed)
        for marker in (capture.BODY, capture.LOOP):
            changed = installed.replace(marker, marker + b'  -- divergent body\n')
            with self.assertRaises(ValueError):
                capture.install_caller(changed, original)

    def test_changed_key_rejected(self):
        fake = b'def controller.lifecycle_inbox.source_work.full.key\n  := ok none\n\ndef other := false\n'
        with self.assertRaises(ValueError):
            key_body(fake)
        with self.assertRaises(ValueError):
            render_key(MARKER, fake, fake)

    def test_source_coordinates_only(self):
        line = b"    Source: 'full.rs', lines 4:0-7:1 -/"
        other = b"    Source: 'full.rs', lines 9:0-12:1 -/"
        normal = lambda data: capture.POSITION.sub(rb'\1#', data)
        self.assertEqual(normal(line), normal(other))
        self.assertNotEqual(normal(line), normal(other.replace(b'full.rs', b'codec.rs')))
        self.assertNotEqual(normal(capture.START), normal(capture.SKIP))

    def test_loop_and_entry_must_come_from_the_same_definition(self):
        rust = 'crate::source::read'
        decl = dict(def_id=2, item_meta=dict(name=[{'Ident': [p, 0]} for p in rust.split('::')],
                                             opacity='Transparent'), body={'Structured': {}})
        rows = [dict(rust_name=rust, lean_name='Reader.source.read' + suffix, def_id=2, is_local=True,
                     is_opaque=False, lean_file='Reader/Funs.lean', source={'file': 'read.rs'})
                for suffix in ('', '_loop', '_loop.body')]
        def verify(table):
            check_function_mapping([decl], table, rust, 'Reader', 'read.rs', has_loop=True)
        verify(rows)
        for invalid in (rows[1:], rows + rows[-1:], rows[:2] + [dict(rows[2], def_id=3)],
                        rows[:2] + [dict(rows[2], is_opaque=True)]):
            with self.assertRaises(ValueError):
                verify(invalid)


if __name__ == '__main__':
    unittest.main()
