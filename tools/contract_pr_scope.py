"""Find required PR proof pages for contracts registered in the reviewed base."""

import argparse
import json
from pathlib import PurePosixPath
import subprocess
import tomllib

from tools.pr_scope import LEAN


DIRECTORY = "verification/contract-scenarios"


def git(*args):
    return subprocess.check_output(["git", *args], text=True)


def required_pages(base, changed):
    pages = set()
    for name in git("ls-tree", "-r", "--name-only", base, "--", DIRECTORY).splitlines():
        if PurePosixPath(name).suffix != ".toml":
            continue
        suite = tomllib.loads(git("show", f"{base}:{name}"))
        if suite.get("source") not in changed:
            continue
        proofs = suite.get("proofs")
        if (not isinstance(proofs, dict) or not proofs
                or any(not isinstance(p, str) or not LEAN.fullmatch(p) for p in proofs.values())):
            raise ValueError(f"invalid contract proof page registration: {name}")
        pages.update(proofs.values())
    return sorted(pages)


def require_scope(base, changed, selected):
    missing = set(required_pages(base, changed)) - set(selected)
    if missing:
        raise ValueError("PR scope omits registered contract proofs: " + ", ".join(sorted(missing)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True)
    args = parser.parse_args()
    base = git("rev-parse", "--verify", "--end-of-options", args.base + "^{commit}").strip()
    changed = git("diff", "--name-only", "--no-renames", "-z", base, "--").split("\0")
    print(json.dumps(required_pages(base, changed)))
