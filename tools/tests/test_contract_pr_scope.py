import subprocess
import unittest

from tools.contract_pr_scope import imports, plan_scope, require_scope


class ContractImportScopeTests(unittest.TestCase):
    def setUp(self):
        self.base = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        self.model = "SandboxModel/Boundaries/BoundedWriter/Model.lean"
        self.pages = [
            "SandboxModel/Boundaries/BoundedWriter/Audit.lean",
            "SandboxModel/Boundaries/BoundedWriter/Refinement.lean",
        ]

    def test_import_header_ignores_nested_comments_and_body(self):
        self.assertEqual(imports("/- /- import Hidden -/ -/\nimport Aeneas -- comment\n"
                                 "import Lean.Util.CollectAxioms\ndef x := 0\n"),
                         ["Aeneas", "Lean.Util.CollectAxioms"])

    def test_import_only_change_selects_registered_downstream_pages(self):
        plan = plan_scope(self.base, [self.model])
        self.assertEqual(plan["lean"], self.pages)
        self.assertEqual(plan["affected_inputs"], [self.model])
        self.assertFalse(plan["fallback"])

    def test_mixed_scope_needs_original_acceptance_beyond_selected_proofs(self):
        mixed = [self.model, "controller-service/src/lib.rs"]
        self.assertTrue(plan_scope(self.base, mixed)["fallback"])
        with self.assertRaisesRegex(ValueError, "Original PR acceptance required"):
            require_scope(self.base, mixed, self.pages)
        self.assertTrue(require_scope(self.base, mixed, self.pages, rust=["original-test"])["fallback"])
        with self.assertRaisesRegex(ValueError, "Original PR acceptance required"):
            require_scope(self.base, ["controller-service/src/lib.rs"], [])
        self.assertFalse(require_scope(self.base, ["README.md"], [])["fallback"])
