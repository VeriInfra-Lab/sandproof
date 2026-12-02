"""Admit the real non-stale service responses from one work directory."""
import json
from pathlib import Path
import sys

expected = ("Guard", "Waiting", "Transition", "Audit", "LostDeadline", "ReplacedObservation")
records = [json.loads(line) for line in Path(sys.argv[1]).read_text().splitlines()]
if len(records) != len(expected):
    raise ValueError("incomplete Lean service results")
for name, record in zip(expected, records, strict=True):
    request = record["request"]
    if (record["stale"] or request["tool"] != "lean_diagnostic_messages"
            or request["arguments"]["file_path"] != f"BranchObservationGuardProof/{name}.lean"
            or request["expected_sha256"] != record["revision"]["file_sha256"]):
        raise ValueError("wrong or stale Lean file")
    result = record["result"]["structuredContent"]
    diagnostic = result.get("result", result)
    if (diagnostic.get("partial") is not False or diagnostic.get("success") is not True
            or diagnostic.get("timed_out") or diagnostic.get("failed_dependencies")
            or any(item.get("severity") in ("error", 1) for item in diagnostic.get("items", []))):
        raise ValueError(f"Lean service proof check failed: {name}")
    print(f'{name}: complete, non-stale, {record["revision"]["file_sha256"]}')
