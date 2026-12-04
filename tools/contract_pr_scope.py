"""Plan registered contract proofs from Lean imports in both revisions."""

import argparse
import json
from pathlib import Path, PurePosixPath
import re
import subprocess
import tomllib

from tools.pr_scope import LEAN


DIRECTORY = "verification/contract-scenarios"
MODULE = r"[A-Za-z_][A-Za-z_0-9]*(?:\.[A-Za-z_][A-Za-z_0-9]*)*"
IMPORT = re.compile(rf"(?:(?:public|private|meta)\s+)*import\s+(?:all\s+)?({MODULE})")
CONFIG = {"lakefile.toml", "lake-manifest.json", "lean-toolchain"}


class UnknownScope(ValueError):
    pass


def git(*args):
    return subprocess.check_output(["git", *args], text=True)


def imports(source):
    depth = 0
    result = []
    for line in source.splitlines():
        tokens = []
        for token in re.split(r"(/-|-/|--)", line):
            if token == "/-":
                depth += 1
            elif token == "-/" and depth:
                depth -= 1
                if not depth:
                    tokens.append(" ")
            elif not depth:
                if token == "--":
                    break
                tokens.append(token)
        header = "".join(tokens).strip()
        if not header or header in {"module", "prelude"}:
            continue
        if match := IMPORT.fullmatch(header):
            result.append(match[1])
        elif re.match(r"(?:(?:public|private|meta)\s+)*import\b", header):
            raise UnknownScope(f"unsupported Lean import declaration: {header}")
        else:
            break
    if depth:
        raise UnknownScope("unterminated comment in Lean import header")
    return result


class LeanInputs:
    def __init__(self, revision):
        self.revision = revision
        tree = git("ls-tree", "-rz", revision) if revision else git("ls-files", "--stage", "-z")
        self.files = {}
        for record in tree.split("\0"):
            if record:
                metadata, path = record.split("\t", 1)
                self.files[path] = metadata.split()[0]
        config = tomllib.loads(self.read("lakefile.toml"))
        self.libraries = [(lib["name"], lib.get("srcDir", ".")) for lib in config["lean_lib"]]
        self.external = {"Init", "Lean", "Std", "Lake"}
        manifest = json.loads(self.read("lake-manifest.json"))
        self.external.update(pkg["name"][0].upper() + pkg["name"][1:] for pkg in manifest["packages"])

    def read(self, path):
        if self.files.get(path) not in {"100644", "100755"}:
            raise UnknownScope(f"missing or nonregular Lean input: {path}")
        if self.revision:
            return git("show", f"{self.revision}:{path}")
        if Path(path).resolve() != Path.cwd() / path or not Path(path).is_file():
            raise UnknownScope(f"missing or nonregular Lean input: {path}")
        return Path(path).read_text()

    def closure(self, roots):
        seen = set()
        pending = list(roots)
        while pending:
            path = pending.pop()
            if path in seen:
                continue
            seen.add(path)
            for module in imports(self.read(path)):
                matches = {
                    (PurePosixPath(root) / (module.replace(".", "/") + ".lean")).as_posix()
                    for name, root in self.libraries
                    if module == name or module.startswith(name + ".")
                }
                local = matches & self.files.keys()
                if len(local) == 1:
                    pending.extend(local)
                elif matches or module.partition(".")[0] not in self.external:
                    raise UnknownScope(f"cannot resolve Lean import {module} from {path}")
        return seen


def plan_scope(base, changed, candidate=None, suite_path=None):
    changed = set(changed) - {""}
    pages = set()
    covered = set()
    reasons = set()
    registrations = [
        name for name in git("ls-tree", "-r", "--name-only", base, "--", DIRECTORY).splitlines()
        if name.endswith(".toml") and (suite_path is None or name == suite_path)
    ]
    if suite_path and not registrations:
        raise ValueError(f"unregistered contract suite: {suite_path}")
    if registrations and changed:
        if changed & CONFIG:
            return {"lean": [], "fallback": True, "unclassified": sorted(changed),
                    "reasons": ["Lake configuration changed"], "affected_inputs": []}
        try:
            before, after = LeanInputs(base), LeanInputs(candidate)
        except UnknownScope as error:
            return {"lean": [], "fallback": True, "unclassified": sorted(changed),
                    "reasons": [str(error)], "affected_inputs": []}
        for name in registrations:
            suite = tomllib.loads(git("show", f"{base}:{name}"))
            proofs = suite.get("proofs")
            source = suite.get("source")
            if (not isinstance(proofs, dict) or not proofs or not isinstance(source, str)
                    or not LEAN.fullmatch(source)
                    or any(not isinstance(p, str) or not LEAN.fullmatch(p) for p in proofs.values())):
                raise ValueError(f"invalid contract proof registration: {name}")
            roots = {source, *proofs.values()}
            try:
                inputs = before.closure(roots) | after.closure(roots)
            except UnknownScope as error:
                reasons.add(str(error))
                continue
            affected = changed & inputs
            if affected:
                pages.update(proofs.values())
                covered.update(affected)
    # A docs-only PR can use its existing empty checklist. Mixed or unmapped
    # inputs use the existing reviewed PR checklist and runner.
    docs_only = all(path.endswith(".md") for path in changed)
    unknown = changed - covered
    fallback = bool(reasons) or bool(unknown and not docs_only)
    return {"lean": sorted(pages), "fallback": fallback, "unclassified": sorted(unknown),
            "reasons": sorted(reasons), "affected_inputs": sorted(covered)}


def required_pages(base, changed):
    return plan_scope(base, changed)["lean"]


def require_scope(base, changed, selected, *, rust=()):
    plan = plan_scope(base, changed)
    missing = set(plan["lean"]) - set(selected)
    if missing:
        raise ValueError("PR scope omits registered contract proofs: " + ", ".join(sorted(missing)))
    if plan["fallback"] and not (set(selected) - set(plan["lean"]) or rust):
        raise ValueError("Original PR acceptance required for unresolved changes. Select checks in sandproof-scope.")
    return plan


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True)
    parser.add_argument("--json-plan", action="store_true")
    parser.add_argument("--suite")
    args = parser.parse_args()
    base = git("rev-parse", "--verify", "--end-of-options", args.base + "^{commit}").strip()
    changed = git("diff", "--name-only", "--no-renames", "-z", base, "--").split("\0")
    changed += git("ls-files", "--others", "--exclude-standard", "-z").split("\0")
    plan = plan_scope(base, changed, suite_path=args.suite)
    print(json.dumps(plan if args.json_plan else plan["lean"]))
