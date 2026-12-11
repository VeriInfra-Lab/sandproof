#!/usr/bin/env python3
"""Check local inline Markdown file links, fragment anchors, and docs topic index (offline)."""

from collections import Counter
from pathlib import Path
import re
import subprocess
import sys
import unicodedata
from urllib.parse import unquote, urlsplit


ROOT = Path(__file__).resolve().parents[1]
LINK = re.compile(r"!?\[[^\]\n]*\]\(([^)\n]+)\)")
HEADING = re.compile(r"^\s{0,3}(#{1,6})\s+(.+?)\s*$")
HTML_ANCHOR = re.compile(r'<a\s+[^>]*(?:id|name)\s*=\s*["\']([^"\']+)["\']', re.IGNORECASE)
INLINE_LINK_TEXT = re.compile(r"\[([^\]]+)\]\([^)]+\)")
INLINE_CODE = re.compile(r"`([^`]*)`")
HTML_TAG = re.compile(r"<[^>]+>")


def iter_non_fenced_lines(markdown):
    """Yield lines outside fenced code blocks."""
    fence = None
    for line in markdown.splitlines():
        stripped = line.lstrip()
        if stripped.startswith(("```", "~~~")):
            marker = stripped[0]
            if fence is None:
                fence = marker
            elif fence == marker:
                fence = None
            continue
        if fence is not None:
            continue
        yield line


def github_slug(heading_text):
    """Approximate GitHub Flavored Markdown heading slug rules (incl. CJK)."""
    text = heading_text.strip()
    text = re.sub(r"\s+#+\s*$", "", text)
    text = INLINE_LINK_TEXT.sub(r"\1", text)
    text = INLINE_CODE.sub(r"\1", text)
    text = HTML_TAG.sub("", text)
    out = []
    for ch in text.lower():
        if ch in (" ", "-"):
            out.append("-")
        elif ch == "_":
            out.append("_")
        else:
            cat = unicodedata.category(ch)
            if cat[0] in ("L", "N"):
                out.append(ch)
    return "".join(out)


def anchors_in(markdown):
    """Collect valid GitHub heading slugs and explicit HTML <a id/name> anchors."""
    anchors = set()
    counts = Counter()
    for line in iter_non_fenced_lines(markdown):
        for match in HTML_ANCHOR.finditer(line):
            anchors.add(match.group(1).strip().lower())
        match = HEADING.match(line)
        if not match:
            continue
        slug = github_slug(match.group(2))
        if not slug:
            continue
        seen = counts[slug]
        counts[slug] += 1
        anchors.add(slug if seen == 0 else f"{slug}-{seen}")
    return anchors


def link_references(markdown):
    """Yield (path_str, fragment_str) for local Markdown links outside fenced code."""
    for line in iter_non_fenced_lines(markdown):
        for match in LINK.finditer(line):
            value = match.group(1).strip()
            if value.startswith("<"):
                value = value[1:].split(">", 1)[0]
            else:
                value = value.split()[0] if value else ""
            parsed = urlsplit(value)
            if parsed.scheme or parsed.netloc:
                continue
            path_part = unquote(parsed.path)
            frag_part = unquote(parsed.fragment)
            if not path_part and not frag_part:
                continue
            yield path_part, frag_part


def targets(markdown):
    """Yield inline local file link targets outside fenced code; external/anchor-only links ignored."""
    for path_part, _ in link_references(markdown):
        if path_part:
            yield path_part


def validate(root, files):
    root = root.resolve()
    errors = []
    index = root / "docs/README.md"
    indexed = set()
    anchor_cache = {}

    def get_anchors(md_path):
        if md_path not in anchor_cache:
            anchor_cache[md_path] = anchors_in(md_path.read_text(encoding="utf-8"))
        return anchor_cache[md_path]

    for file in files:
        path = root / file
        text = path.read_text(encoding="utf-8")
        for target, fragment in link_references(text):
            resolved = path.resolve() if not target else (path.parent / target).resolve()
            if not resolved.is_relative_to(root):
                errors.append(f"{file}: link escapes repository: {target}")
                continue
            if not resolved.exists():
                errors.append(f"{file}: missing link target: {target}")
                continue
            if path == index and target:
                indexed.add(resolved)
            if fragment and resolved.is_file() and resolved.suffix.lower() == ".md":
                if fragment.lower() not in get_anchors(resolved):
                    ref = f"{target}#{fragment}" if target else f"#{fragment}"
                    errors.append(f"{file}: missing anchor target: {ref}")

    if not index.is_file():
        errors.append("Missing docs/README.md topic index.")
    for file in files:
        path = root / file
        if file.startswith("docs/") and path != index and path.resolve() not in indexed:
            errors.append(f"{file}: not listed in docs/README.md.")
    return errors


def main():
    listed = subprocess.check_output(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--", "*.md"],
        cwd=ROOT,
    ).decode("utf-8").split("\0")
    # Deleted tracked files remain in the index until staged; they are not inputs.
    files = sorted({file for file in listed if file and (ROOT / file).is_file()})
    errors = validate(ROOT, files)
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        return 1
    print(f"Documentation checks passed: {len(files)} Markdown files, local links, anchors and topic index.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
