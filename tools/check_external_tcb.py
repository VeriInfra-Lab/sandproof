#!/usr/bin/env python3
"""Deterministic CI gate auditing proofs/External/** and ExternalBridgeEquiv.lean."""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]

FORBIDDEN_KEYWORDS = (
    "axiom",
    "sorry",
    "admit",
    "native_decide",
    "unsafe",
    "partial",
    "opaque",
    "extern",
    "implemented_by",
)
FORBIDDEN_RE = re.compile(r"\b(?:" + "|".join(FORBIDDEN_KEYWORDS) + r")\b")
ATTR_RE = re.compile(r'@\[\s*(rust_type|rust_fun)\s+"([^"]+)"\s*\]', re.DOTALL)

# Explicit audited allowlist of every @[rust_type "..."] in proofs/External/**/*.lean.
RUST_TYPE_ALLOWLIST: dict[str, dict[str, str]] = {
    "core::num::niche_types::NonZeroU16Inner": {"category": "stdlib_combinator"},
    "core::num::niche_types::NonZeroU64Inner": {"category": "stdlib_combinator"},
    "core::num::nonzero::NonZero": {"category": "stdlib_combinator"},
    "sandproof_protocol::ResourceId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::internal::PositiveCounter": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::NodeId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::DeploymentId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::TenantId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::SandboxId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::OperationId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::LogicalActionId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::lifecycle::authority::CenterId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::lifecycle::identity::CaptureId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::lifecycle::identity::IncarnationId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::lifecycle::digest::ContentDigest": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::lifecycle::identity::RequestSequence": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::lifecycle::identity::RequestWindowId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::lifecycle::identity::SessionId": {"category": "trivial_newtype_getter"},
    "sandproof_protocol::lifecycle::identity::RetentionWindowId": {"category": "trivial_newtype_getter"},
    "sandbox_controller_core::capture::CaptureHandoff": {
        "category": "cross_crate_bridged",
        "theorem": "capture_handoff_may_stop_original_bridge_spec",
    },
}

# Explicit audited allowlist of every @[rust_fun "..."] in proofs/External/**/*.lean.
RUST_FUN_ALLOWLIST: dict[str, dict[str, str]] = {
    # stdlib_combinator
    "core::convert::num::{core::convert::TryFrom<u64, u128, core::num::error::TryFromIntError>}::try_from": {
        "category": "stdlib_combinator",
    },
    "core::option::{core::option::Option<@T>}::as_ref": {
        "category": "stdlib_combinator",
    },
    "core::option::{core::option::Option<@T>}::map": {
        "category": "stdlib_combinator",
    },
    "core::result::{core::result::Result<@T, @E>}::ok": {
        "category": "stdlib_combinator",
    },
    "sandproof_protocol::lifecycle::authority::{core::clone::Clone<sandproof_protocol::lifecycle::authority::AcceptedLifecycleIntent>}::clone": {
        "category": "stdlib_combinator",
    },
    "sandbox_controller_core::capture::{sandbox_controller_core::capture::CaptureHandoff}::{core::ops::function::FnOnce<@, (sandbox_controller_core::capture::CaptureHandoff), bool>}::call_once": {
        "category": "stdlib_combinator",
    },
    "sandbox_controller_core::model::OperationResult::Paused": {
        "category": "stdlib_combinator",
    },
    "sandbox_controller_core::model::OperationResult::{core::ops::function::FnOnce<@, (sandbox_controller_core::model::RestoreSource), sandbox_controller_core::model::OperationResult>}::call_once": {
        "category": "stdlib_combinator",
    },
    # trivial_newtype_getter
    "sandproof_protocol::lifecycle::identity::{sandproof_protocol::lifecycle::identity::CaptureId}::get": {
        "category": "trivial_newtype_getter",
    },
    # derived_partial_eq
    "sandproof_protocol::lifecycle::identity::{core::cmp::PartialEq<sandproof_protocol::lifecycle::identity::SessionId, sandproof_protocol::lifecycle::identity::SessionId>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandproof_protocol::lifecycle::identity::{core::cmp::PartialEq<sandproof_protocol::lifecycle::identity::OperationKey, sandproof_protocol::lifecycle::identity::OperationKey>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandproof_protocol::lifecycle::public::{core::cmp::PartialEq<sandproof_protocol::lifecycle::public::CreateParameters, sandproof_protocol::lifecycle::public::CreateParameters>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::capture::{core::cmp::PartialEq<sandbox_controller_core::capture::CaptureCommit, sandbox_controller_core::capture::CaptureCommit>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::VmId, sandbox_controller_core::ids::VmId>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::FsId, sandbox_controller_core::ids::FsId>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::SandboxId, sandbox_controller_core::ids::SandboxId>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::OperationId, sandbox_controller_core::ids::OperationId>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::ids::{core::cmp::PartialEq<sandbox_controller_core::ids::TenantId, sandbox_controller_core::ids::TenantId>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::maintenance::slots::{core::cmp::PartialEq<sandbox_controller_core::maintenance::slots::HostSlotId, sandbox_controller_core::maintenance::slots::HostSlotId>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::maintenance::slots::{core::cmp::PartialEq<sandbox_controller_core::maintenance::slots::HostBinding, sandbox_controller_core::maintenance::slots::HostBinding>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::Actor, sandbox_controller_core::model::Actor>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::Phase, sandbox_controller_core::model::Phase>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::RestoreSource, sandbox_controller_core::model::RestoreSource>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::OperationResult, sandbox_controller_core::model::OperationResult>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::OperationKind, sandbox_controller_core::model::OperationKind>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::OperationStatus, sandbox_controller_core::model::OperationStatus>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::EffectId, sandbox_controller_core::model::EffectId>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::OperationKey, sandbox_controller_core::model::OperationKey>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandproof_protocol::{core::cmp::PartialEq<sandproof_protocol::WorkAction<@C>, sandproof_protocol::WorkAction<@C>>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandproof_protocol::lifecycle::digest::{core::cmp::PartialEq<sandproof_protocol::lifecycle::digest::ContentDigest, sandproof_protocol::lifecycle::digest::ContentDigest>}::eq": {
        "category": "derived_partial_eq",
    },
    "sandproof_protocol::lifecycle::identity::{core::cmp::PartialEq<sandproof_protocol::lifecycle::identity::IncarnationId, sandproof_protocol::lifecycle::identity::IncarnationId>}::eq": {
        "category": "derived_partial_eq",
    },
    # cross_crate_bridged
    "sandproof_protocol::lifecycle::unload::{sandproof_protocol::lifecycle::unload::UnloadOutcome}::continued": {
        "category": "cross_crate_bridged",
        "theorem": "unload_outcome_continued_bridge_spec",
    },
    "sandbox_controller_core::capture::{sandbox_controller_core::capture::CaptureHandoff}::commit": {
        "category": "cross_crate_bridged",
        "theorem": "capture_handoff_commit_bridge_spec",
    },
    "sandbox_controller_core::capture::{sandbox_controller_core::capture::CaptureHandoff}::may_stop_original": {
        "category": "cross_crate_bridged",
        "theorem": "capture_handoff_may_stop_original_bridge_spec",
    },
    "sandbox_controller_core::model::{sandbox_controller_core::model::EffectId}::command": {
        "category": "cross_crate_bridged",
        "theorem": "effect_id_command_bridge_equiv",
    },
    "sandproof_protocol::lifecycle::identity::{sandproof_protocol::lifecycle::identity::IncarnationId}::checked_next": {
        "category": "cross_crate_bridged",
        "theorem": "incarnation_id_checked_next_bridge_equiv",
    },
}


def strip_lean_comments(text: str, *, strip_strings: bool = False) -> str:
    """Remove Lean `--` line comments and nested `/- ... -/` block comments."""
    out: list[str] = []
    i = 0
    n = len(text)
    block_depth = 0
    in_string = False

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        if block_depth > 0:
            if ch == "/" and nxt == "-":
                block_depth += 1
                i += 2
            elif ch == "-" and nxt == "/":
                block_depth -= 1
                i += 2
            else:
                if ch == "\n":
                    out.append("\n")
                i += 1
            continue

        if in_string:
            if ch == "\\" and i + 1 < n:
                if not strip_strings:
                    out.append(text[i : i + 2])
                i += 2
                continue
            if ch == '"':
                in_string = False
                if not strip_strings:
                    out.append(ch)
                i += 1
                continue
            if not strip_strings:
                out.append(ch)
            elif ch == "\n":
                out.append("\n")
            i += 1
            continue

        if ch == "-" and nxt == "-":
            while i < n and text[i] != "\n":
                i += 1
            continue

        if ch == "/" and nxt == "-":
            block_depth = 1
            i += 2
            continue

        if ch == '"':
            in_string = True
            if not strip_strings:
                out.append(ch)
            else:
                out.append('""')
            i += 1
            continue

        out.append(ch)
        i += 1

    return "".join(out)


def find_forbidden_tokens(text: str) -> list[str]:
    """Return forbidden Lean keywords outside comments and string literals."""
    cleaned = strip_lean_comments(text, strip_strings=True)
    return sorted(set(FORBIDDEN_RE.findall(cleaned)))


def normalize_ws(text: str) -> str:
    return re.sub(r"\s+", " ", text).strip()


def check_partial_eq_body(rust_name: str, body: str) -> str | None:
    """Ensure every derived_partial_eq body implements exact equality."""
    if ":=" not in body:
        return f"{rust_name}: missing `:=` in derived_partial_eq definition"
    rhs = normalize_ws(body.split(":=", 1)[1])
    if rhs == "ok (decide (a = b))":
        return None
    if (
        rust_name
        == "sandproof_protocol::{core::cmp::PartialEq<sandproof_protocol::WorkAction<@C>, sandproof_protocol::WorkAction<@C>>}::eq"
        and rhs
        == "do if decide (a.identity = b.identity) then corecmpPartialEqInst.eq a.command b.command else ok false"
    ):
        return None
    return f"{rust_name}: unexpected derived_partial_eq body `{rhs}`"


def check_trivial_getter_body(rust_name: str, body: str) -> str | None:
    if ":=" not in body:
        return f"{rust_name}: missing `:=` in trivial_newtype_getter definition"
    rhs = normalize_ws(body.split(":=", 1)[1])
    if rhs != "ok self.val":
        return f"{rust_name}: unexpected trivial_newtype_getter body `{rhs}`"
    return None


def check_content_digest_def(body: str) -> str | None:
    normalized = normalize_ws(body)
    if "String" in normalized:
        return f"ContentDigest must not use `String`: `{normalized}`"
    if not re.search(
        r"structure\s+sandproof_protocol\.lifecycle\.digest\.ContentDigest\s+where\s+"
        r"val\s*:\s*(?:Aeneas\.Std\.)?Array\s+Std\.U8\s+32#usize\b",
        normalized,
    ):
        return f"ContentDigest must define `val : Aeneas.Std.Array Std.U8 32#usize`, got `{normalized}`"
    return None


def extract_attributes(cleaned_text: str) -> list[tuple[str, str, str]]:
    """Return list of (attr_kind, rust_symbol, body_slice) from comment-stripped Lean text."""
    matches = list(ATTR_RE.finditer(cleaned_text))
    items: list[tuple[str, str, str]] = []
    for idx, match in enumerate(matches):
        kind = match.group(1)
        symbol = match.group(2)
        start = match.end()
        end = matches[idx + 1].start() if idx + 1 < len(matches) else len(cleaned_text)
        body = cleaned_text[start:end]
        body = re.split(r"(?:^|\n)\s*end\b", body, maxsplit=1)[0]
        items.append((kind, symbol, body))
    return items


def audit_external_tcb(repo_root: Path = ROOT) -> tuple[bool, list[str], dict[str, int]]:
    external_dir = repo_root / "proofs" / "External"
    bridge_path = repo_root / "proofs" / "Properties" / "ExternalBridgeEquiv.lean"

    errors: list[str] = []
    if not external_dir.is_dir():
        return False, [f"missing directory: {external_dir}"], {}
    if not bridge_path.is_file():
        return False, [f"missing bridge proof file: {bridge_path}"], {}

    lean_files = sorted(external_dir.rglob("*.lean"))
    if not lean_files:
        return False, [f"no .lean files found under {external_dir}"], {}

    bridge_raw = bridge_path.read_text(encoding="utf-8")
    bridge_forbidden = find_forbidden_tokens(bridge_raw)
    if bridge_forbidden:
        errors.append(
            f"{bridge_path.relative_to(repo_root)}: forbidden Lean keywords: {', '.join(bridge_forbidden)}"
        )
    bridge_cleaned = strip_lean_comments(bridge_raw)

    rust_types = 0
    rust_funs = 0
    bridged_count = 0
    forbidden_count = len(bridge_forbidden)
    seen_content_digest = False

    for path in lean_files:
        rel = path.relative_to(repo_root)
        raw = path.read_text(encoding="utf-8")
        forbidden = find_forbidden_tokens(raw)
        if forbidden:
            forbidden_count += len(forbidden)
            errors.append(f"{rel}: forbidden Lean keywords: {', '.join(forbidden)}")

        cleaned = strip_lean_comments(raw)
        for kind, symbol, body in extract_attributes(cleaned):
            if kind == "rust_type":
                rust_types += 1
                spec = RUST_TYPE_ALLOWLIST.get(symbol)
                if spec is None:
                    errors.append(f"{rel}: unlisted @[rust_type \"{symbol}\"]")
                    continue
                if symbol == "sandproof_protocol::lifecycle::digest::ContentDigest":
                    seen_content_digest = True
                    err = check_content_digest_def(body)
                    if err is not None:
                        errors.append(f"{rel}: {err}")
                if spec["category"] == "cross_crate_bridged":
                    thm = spec["theorem"]
                    if not re.search(rf"\btheorem\s+{re.escape(thm)}\b", bridge_cleaned):
                        errors.append(
                            f"{rel}: @[rust_type \"{symbol}\"] missing theorem `{thm}` in {bridge_path.relative_to(repo_root)}"
                        )
            elif kind == "rust_fun":
                rust_funs += 1
                spec = RUST_FUN_ALLOWLIST.get(symbol)
                if spec is None:
                    errors.append(f"{rel}: unlisted @[rust_fun \"{symbol}\"]")
                    continue
                category = spec["category"]
                if category == "derived_partial_eq":
                    err = check_partial_eq_body(symbol, body)
                    if err is not None:
                        errors.append(f"{rel}: {err}")
                elif category == "trivial_newtype_getter":
                    err = check_trivial_getter_body(symbol, body)
                    if err is not None:
                        errors.append(f"{rel}: {err}")
                elif category == "cross_crate_bridged":
                    bridged_count += 1
                    thm = spec["theorem"]
                    if not re.search(rf"\btheorem\s+{re.escape(thm)}\b", bridge_cleaned):
                        errors.append(
                            f"{rel}: @[rust_fun \"{symbol}\"] missing theorem `{thm}` in {bridge_path.relative_to(repo_root)}"
                        )

    if not seen_content_digest:
        errors.append("missing @[rust_type \"sandproof_protocol::lifecycle::digest::ContentDigest\"]")

    stats = {
        "rust_types": rust_types,
        "rust_funs": rust_funs,
        "bridged": bridged_count,
        "forbidden": forbidden_count,
    }
    return len(errors) == 0, errors, stats


class CheckExternalTcbTests(unittest.TestCase):
    """Red-team regression tests verifying every failure condition is blocked."""

    def _make_valid_repo(self, tmp: Path) -> Path:
        ext_cc = tmp / "proofs" / "External" / "SandproofCenterCore"
        ext_cs = tmp / "proofs" / "External" / "SandproofControllerService"
        props = tmp / "proofs" / "Properties"
        ext_cc.mkdir(parents=True)
        ext_cs.mkdir(parents=True)
        props.mkdir(parents=True)

        (ext_cc / "TypesExternal.lean").write_text(
            '@[rust_type "sandproof_protocol::lifecycle::digest::ContentDigest"]\n'
            "structure sandproof_protocol.lifecycle.digest.ContentDigest where\n"
            "  val : Aeneas.Std.Array Std.U8 32#usize\n"
            "  deriving DecidableEq\n",
            encoding="utf-8",
        )
        (ext_cc / "FunsExternal.lean").write_text(
            '@[rust_fun "sandproof_protocol::lifecycle::identity::{sandproof_protocol::lifecycle::identity::CaptureId}::get"]\n'
            "def get (self : CaptureId) : Result Std.U64 := ok self.val\n"
            '@[rust_fun "sandproof_protocol::lifecycle::unload::{sandproof_protocol::lifecycle::unload::UnloadOutcome}::continued"]\n'
            "def continued (self : UnloadOutcome) : Result (Option Facts) := ok none\n",
            encoding="utf-8",
        )
        (ext_cs / "FunsExternal.lean").write_text(
            '@[rust_fun "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::Phase, sandbox_controller_core::model::Phase>}::eq"]\n'
            "def eq (a b : Phase) : Result Bool := ok (decide (a = b))\n",
            encoding="utf-8",
        )
        (props / "ExternalBridgeEquiv.lean").write_text(
            "theorem unload_outcome_continued_bridge_spec : True := trivial\n",
            encoding="utf-8",
        )
        return tmp

    def test_valid_minimal_passes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            ok, errors, stats = audit_external_tcb(self._make_valid_repo(Path(td)))
            self.assertTrue(ok, errors)
            self.assertEqual(stats["forbidden"], 0)

    def test_unlisted_rust_type_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = self._make_valid_repo(Path(td))
            p = repo / "proofs" / "External" / "SandproofCenterCore" / "TypesExternal.lean"
            p.write_text(
                p.read_text(encoding="utf-8") + '\n@[rust_type "evil::HiddenType"]\nstructure X where\n',
                encoding="utf-8",
            )
            ok, errors, _ = audit_external_tcb(repo)
            self.assertFalse(ok)
            self.assertTrue(any("unlisted @[rust_type \"evil::HiddenType\"]" in e for e in errors))

    def test_unlisted_rust_fun_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = self._make_valid_repo(Path(td))
            p = repo / "proofs" / "External" / "SandproofControllerService" / "FunsExternal.lean"
            p.write_text(
                p.read_text(encoding="utf-8") + '\n@[rust_fun "evil::bypass"]\ndef b : Result Bool := ok true\n',
                encoding="utf-8",
            )
            ok, errors, _ = audit_external_tcb(repo)
            self.assertFalse(ok)
            self.assertTrue(any("unlisted @[rust_fun \"evil::bypass\"]" in e for e in errors))

    def test_content_digest_string_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = self._make_valid_repo(Path(td))
            p = repo / "proofs" / "External" / "SandproofCenterCore" / "TypesExternal.lean"
            p.write_text(
                '@[rust_type "sandproof_protocol::lifecycle::digest::ContentDigest"]\n'
                "structure sandproof_protocol.lifecycle.digest.ContentDigest where\n"
                "  val : String\n",
                encoding="utf-8",
            )
            ok, errors, _ = audit_external_tcb(repo)
            self.assertFalse(ok)
            self.assertTrue(any("ContentDigest" in e for e in errors))

    def test_forbidden_keywords_rejected(self) -> None:
        for kw in FORBIDDEN_KEYWORDS:
            with tempfile.TemporaryDirectory() as td:
                repo = self._make_valid_repo(Path(td))
                p = repo / "proofs" / "External" / "SandproofCenterCore" / "FunsExternal.lean"
                p.write_text(
                    p.read_text(encoding="utf-8") + f"\n-- comment\n{kw} bad : Prop\n",
                    encoding="utf-8",
                )
                ok, errors, stats = audit_external_tcb(repo)
                self.assertFalse(ok, f"expected {kw} to fail")
                self.assertGreater(stats["forbidden"], 0)
                self.assertTrue(any(kw in e for e in errors))

    def test_tampered_partial_eq_body_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = self._make_valid_repo(Path(td))
            p = repo / "proofs" / "External" / "SandproofControllerService" / "FunsExternal.lean"
            p.write_text(
                '@[rust_fun "sandbox_controller_core::model::{core::cmp::PartialEq<sandbox_controller_core::model::Phase, sandbox_controller_core::model::Phase>}::eq"]\n'
                "def eq (a b : Phase) : Result Bool := ok true\n",
                encoding="utf-8",
            )
            ok, errors, _ = audit_external_tcb(repo)
            self.assertFalse(ok)
            self.assertTrue(any("derived_partial_eq" in e for e in errors))

    def test_missing_bridge_theorem_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo = self._make_valid_repo(Path(td))
            bridge = repo / "proofs" / "Properties" / "ExternalBridgeEquiv.lean"
            bridge.write_text("-- empty\n", encoding="utf-8")
            ok, errors, _ = audit_external_tcb(repo)
            self.assertFalse(ok)
            self.assertTrue(any("unload_outcome_continued_bridge_spec" in e for e in errors))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in red-team regression unit tests.",
    )
    args = parser.parse_args(argv)

    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(CheckExternalTcbTests)
        result = unittest.TextTestRunner(verbosity=2).run(suite)
        return 0 if result.wasSuccessful() else 1

    ok, errors, stats = audit_external_tcb(ROOT)
    if not ok:
        for err in errors:
            print(f"external_tcb_check: FAIL: {err}", file=sys.stderr)
        return 1

    print(
        f"external_tcb_check: OK (rust_types={stats['rust_types']}, "
        f"rust_funs={stats['rust_funs']}, bridged={stats['bridged']}, "
        f"forbidden={stats['forbidden']})"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
