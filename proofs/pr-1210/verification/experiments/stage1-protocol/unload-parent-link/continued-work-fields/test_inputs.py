import unittest

import check_fields as fields


class WorkParentScope(unittest.TestCase):
    def test_namespace_is_the_only_change_to_the_admitted_negative_view(self):
        namespace = fields.NAMESPACE
        work = b'def ' + fields.parent.WORK.encode() + b'\n  actual call\n' + fields.parent.KEEP
        normal = b'namespace ' + namespace + b'\n' + work + b'\nend ' + namespace + b'\n'
        local = normal.replace(fields.parent.KEEP, fields.parent.LOCAL)
        installed = fields.local_view(normal, local)
        self.assertEqual(fields.parent.work_declaration(installed), fields.parent.work_declaration(local))
        self.assertNotIn(namespace, installed)
        for altered in (normal, local + b'\nextra adapter', local.replace(b'actual call', b'skip call')):
            with self.assertRaises(ValueError):
                fields.local_view(normal, altered)


if __name__ == '__main__':
    unittest.main()
