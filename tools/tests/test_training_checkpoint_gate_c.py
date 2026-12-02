"""Gate C uses explicit mode selection and rejects the B-only donor."""
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests/system"))

from _gate_a_guest_assets import verify_assets
from _gate_a_save_config import validate_gate_selection
from _hot_fanout_config import WHOLE_ROOT_B_ONLY_V7_REVISION, WHOLE_ROOT_GATE_C_REVISION


class WholeRootGateCSelectionTests(unittest.TestCase):
    def test_c_requires_its_exact_independent_revision(self):
        for revision, accepted in ((WHOLE_ROOT_GATE_C_REVISION, True),
                                   (WHOLE_ROOT_B_ONLY_V7_REVISION, False),
                                   ("stable-memcg-capture-diag-v6", False)):
            with self.subTest(revision=revision):
                take = dict(gate_b=False, cold_fork=False, live_restore=False,
                            revision=revision, gate_c=True)
                if accepted:
                    validate_gate_selection(**take)
                else:
                    with self.assertRaisesRegex(ValueError, "dedicated"):
                        validate_gate_selection(**take)

    def test_no_ordinary_gate_accepts_c_media_and_no_b_mode_can_enable_c(self):
        for mode in (dict(gate_b=False, cold_fork=False, live_restore=False),
                     dict(gate_b=True, cold_fork=True, live_restore=False),
                     dict(gate_b=True, cold_fork=False, live_restore=True)):
            with self.subTest(mode=mode), self.assertRaisesRegex(ValueError, "explicit Gate C"):
                validate_gate_selection(**mode, revision=WHOLE_ROOT_GATE_C_REVISION)
        with self.assertRaisesRegex(ValueError, "dedicated"):
            validate_gate_selection(gate_b=True, cold_fork=True, live_restore=False,
                                    revision=WHOLE_ROOT_GATE_C_REVISION, gate_c=True)
        validate_gate_selection(gate_b=True, cold_fork=True, live_restore=False,
                                revision=WHOLE_ROOT_B_ONLY_V7_REVISION)

    def test_forged_c_flag_cannot_register_relabelled_b_donor(self):
        root = Path(__file__).resolve().with_name("fixtures")
        receipt = json.loads((root / "gate-b-memcg-receipt.json").read_bytes())
        tools = json.loads((root / "gate-b-memcg-tools.json").read_bytes())
        receipt["binding"]["revision"] = WHOLE_ROOT_GATE_C_REVISION
        receipt["isolated_whole_vm"] = True
        with self.assertRaisesRegex(ValueError, "unregistered exact whole-root Gate C donor"):
            verify_assets(receipt, tools, gate_c=True)
        with self.assertRaisesRegex(ValueError, "Gate C media cannot substitute"):
            verify_assets(receipt, tools, gate_b=True)
