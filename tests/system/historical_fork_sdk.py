#!/usr/bin/env python3
"""Exercise a retained B against the isolated product deployment with stock E2B."""
import runpy as _runpy
from pathlib import Path as _GuardPath
_require_assertions = _runpy.run_path(
    str(_GuardPath(__file__).with_name("_assertions_required.py"))
)["require_assertions"]
_require_assertions()

import argparse
import importlib.metadata
import json
import os
import shlex
import time
from urllib.parse import quote

import httpx
from e2b import Sandbox
from e2b.exceptions import SandboxNotFoundException

from sdk_server_smoke import options

CHECKPOINTS = "/sandproof/lifecycle/checkpoints"
SUBMIT = "/sandproof/lifecycle/checkpoint-operations"


def require(response, status):
    if response.status_code != status:
        raise AssertionError(f"expected HTTP {status}, got {response.status_code}")
    return response


def submit(client, args, sequence):
    current = require(client.get("/sandproof/lifecycle/request-window"), 200).json()["window"]
    if current != args.window:
        raise AssertionError("the owner window changed before the first send")
    request = {
        "protocol_version": 1, "window": args.window, "sequence": sequence,
        "action": {"kind": "fork", "source": {"kind": "checkpoint", "checkpoint": args.checkpoint},
                   "count": args.count},
    }
    endpoint = SUBMIT if args.submit_via_operations else (
        CHECKPOINTS + "/" + quote(args.checkpoint, safe="") + "/branch-batches"
    )
    accepted = require(client.post(endpoint, json=request), 202).json()["operation"]
    if accepted["window"] != args.window or accepted["sequence"] != sequence:
        raise AssertionError("acceptance returned a different operation")
    return accepted


def wait_terminal(client, operation, deadline):
    path = f"/sandproof/lifecycle/operations/{operation['window']}/{operation['sequence']}"
    visited = set()
    while time.monotonic() < deadline:
        view = require(client.get(path), 200).json()
        if view["operation"] != operation:
            raise AssertionError("operation readback changed the original key")
        outcome = view["outcome"]
        visited.add(outcome["state"])
        if outcome["state"] in ("ready", "failed"):
            return outcome, sorted(visited)
        time.sleep(0.1)
    raise TimeoutError(f"original fork remains in {sorted(visited)}")


def missing(branch, sdk):
    try:
        Sandbox.connect(branch, **sdk)
    except SandboxNotFoundException:
        return
    raise AssertionError("unpublished or released branch accepted the stock SDK")


def stale_token(client, sdk, path):
    # The SDK's public data credential is rechecked at the original gateway.
    # Never put it in the report or call an unregistered private relay directly.
    require(client.get("/files", params={"path": path},
                       headers={"X-Access-Token": sdk._envd_access_token}), 401)


def exercise_success(client, sdk, branches, args):
    opened = []
    revoked_first = False
    try:
        for branch in branches:
            connected = Sandbox.connect(branch, **sdk)
            opened.append(connected)
            if connected.sandbox_id != branch:
                raise AssertionError("SDK connected to an unexpected branch")
            if connected.files.read(args.marker) != args.expected_content:
                raise AssertionError("branch did not inherit the retained B file")
            cmd = connected.commands.run("cat -- " + shlex.quote(args.marker), timeout=15)
            if cmd.exit_code or cmd.stdout != args.expected_content:
                raise AssertionError("SDK command used a different B filesystem")
        tokens = {sandbox._envd_access_token for sandbox in opened}
        if None in tokens or "" in tokens or len(tokens) != len(opened):
            raise AssertionError("branch credentials are missing or not unique")

        if not opened[0].kill():
            raise AssertionError("SDK did not accept first branch revocation")
        revoked_first = True
        missing(branches[0], sdk)
        stale_token(client, opened[0], args.marker)
        for sibling in opened[1:]:
            if sibling.files.read(args.marker) != args.expected_content:
                raise AssertionError("first branch revoke affected a sibling")
        return {"branches": branches, "unique_credentials": len(tokens), "revoked_first": True}
    finally:
        for sandbox in opened[int(revoked_first):]:
            if not sandbox.kill():
                raise AssertionError("SDK did not accept branch revocation")
            missing(sandbox.sandbox_id, sdk)
            stale_token(client, sandbox, args.marker)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--management-url", required=True)
    parser.add_argument("--data-url", required=True)
    parser.add_argument("--checkpoint", required=True)
    parser.add_argument("--window", type=int, required=True)
    parser.add_argument("--sequence", type=int, required=True)
    parser.add_argument("--count", type=int, default=2)
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument("--marker", default="/work/checkpoint-marker")
    parser.add_argument("--expected-content", required=True)
    parser.add_argument("--expect-failure", action="store_true")
    parser.add_argument("--submit-via-operations", action="store_true",
                        help="use the standalone #1201 operation endpoint before #1204 composition")
    args = parser.parse_args()
    if not 1 <= args.count <= 64 or args.window <= 0 or args.sequence <= 0 or args.timeout <= 0:
        parser.error("invalid original operation or test budget")
    if importlib.metadata.version("e2b") != "2.51.0":
        raise RuntimeError("run with the repository's locked SDK environment")
    key = os.environ["SANDPROOF_SDK_API_KEY"]
    sdk = options(key, args.management_url, args.data_url)
    with (httpx.Client(base_url=args.management_url, trust_env=False, timeout=15,
                       headers={"X-API-Key": key}) as control,
          httpx.Client(base_url=args.data_url, trust_env=False, timeout=15) as data):
        backing = CHECKPOINTS + "/" + quote(args.checkpoint, safe="")
        require(control.get(backing), 200)
        operation = submit(control, args, args.sequence)
        outcome, observed = wait_terminal(control, operation, time.monotonic() + args.timeout)
        owner = int(operation["owner"])
        batch = f"hf-{owner:016x}-{args.window:016x}-{args.sequence:016x}"
        expected = [f"branch-{batch}-{ordinal}" for ordinal in range(args.count)]
        if args.expect_failure:
            if outcome != {"state": "failed", "reason": "fork_failed"}:
                raise AssertionError("the original injected fork failure did not settle")
            for branch in expected:
                missing(branch, sdk)
            evidence = {"branches_unpublished": len(expected)}
        else:
            if outcome["state"] != "ready" or outcome["completion"]["kind"] != "forked":
                raise AssertionError("the original B did not publish the whole batch")
            branches = [item["execution"]["target"]["branch"]
                        for item in outcome["completion"]["branches"]]
            if branches != expected:
                raise AssertionError("publication changed the original IDs or ordinal order")
            evidence = exercise_success(data, sdk, branches, args)
        require(control.get(backing), 200)
        print(json.dumps({"operation": operation, "checkpoint": args.checkpoint,
                          "observed_states": observed, **evidence}, sort_keys=True))


if __name__ == "__main__":
    main()
