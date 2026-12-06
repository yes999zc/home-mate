#!/usr/bin/env python3
"""Reusable privacy/leak scan gate for the public-sync checklist.

Greps a tree (default: the current working directory) for the literals that
must never reach a public repository, per the "Public Sync, Release &
Homepage Checklist" in AGENTS.md:

- ``home-mate-b([^o]|$)``  private core repo name (the ``[^o]`` keeps
  ``home-mate-bootstrap-*`` seed archives out of the pattern)
- ``192.168.5.``           private LAN addresses
- ``100.67.``              Tailscale addresses
- ``/Users/<name>``        local macOS user paths
- references to the known private documentation paths:
  ``docs/MILESTONES.md``, ``docs/ROADMAP.md``, ``docs/archive/``, ``docs/d/``

The ``yes999zc`` org string is ADVISORY only (reported, exit unaffected):
inside ``github.com/`` URLs it is the public org name; anywhere else it is
usually functional wiring (a pinned private checkout) that must be reviewed
by a human, not scrubbed blindly.

Suppression, always documented:

- inline marker: a line containing ``privacy-scan: allow`` is skipped;
- file allows: ``--allow FILE`` (default ``.privacy-allow`` in the scanned
  root when present) lists one Python regex per line, matched against the
  report-relative path; blank lines and ``#`` comments (including the
  reason) are ignored.

Binary files (NUL byte in the first 8 KiB) are skipped.

Exit codes: 0 = clean (findings: 0; advisories may exist), 1 = findings.

Usage::

    python3 tools/privacy_scan.py                      # scan cwd
    python3 tools/privacy_scan.py /path/to/public-clone
    python3 tools/privacy_scan.py --exclude-dir dist --allow my-allow
"""

from __future__ import annotations

import argparse
import os
import re
import sys
from typing import List, Optional, Sequence, Tuple

DEFAULT_EXCLUDE_DIRS = ("target", "node_modules", ".git", ".zcode")

FINDING_PATTERNS: Tuple[Tuple[str, "re.Pattern[str]"], ...] = (  # noqa: F821
    ("private-repo-name", re.compile(r"home-mate-b([^o]|$)")),
    ("private-gw-repo-name", re.compile(r"home-mate-device-gateway-b\b")),
    ("private-android-repo-name", re.compile(r"home-mate-gateway-android-b\b")),
    ("deprecated-domain", re.compile(r"mymate\.homes")),
    ("lan-ip", re.compile(r"192\.168\.5\.")),
    ("tailscale-ip", re.compile(r"100\.67\.")),
    ("local-user-path", re.compile(r"/Users/[A-Za-z]+")),
    (
        "private-doc-path",
        re.compile(r"docs/(?:MILESTONES\.md|ROADMAP\.md|archive/|d/)"),
    ),
)

ADVISORY_PATTERNS: Tuple[Tuple[str, "re.Pattern[str]"], ...] = (  # noqa: F821
    # Org string outside a github.com URL: usually functional wiring.
    ("org-name-non-url", re.compile(r"(?<!github\.com/)yes999zc")),
)

INLINE_ALLOW_MARKER = "privacy-scan: allow"

BINARY_PROBE_BYTES = 8192
MAX_LINE_CHARS = 200


def compile_allows(path: Optional[str]) -> List["re.Pattern[str]"]:  # noqa: F821
    if not path:
        return []
    allows: List["re.Pattern[str]"] = []
    with open(path, "r", encoding="utf-8") as handle:
        for line in handle:
            rule = line.strip()
            if not rule or rule.startswith("#"):
                continue
            allows.append(re.compile(rule))
    return allows


def is_binary(path: str) -> bool:
    try:
        with open(path, "rb") as handle:
            return b"\x00" in handle.read(BINARY_PROBE_BYTES)
    except OSError:
        return True


def load_allow_file(root: str, explicit: Optional[str]) -> List["re.Pattern[str]"]:  # noqa: F821
    if explicit:
        return compile_allows(explicit)
    default = os.path.join(root, ".privacy-allow")
    if os.path.isfile(default):
        return compile_allows(default)
    return []


def scan_text(
    rel: str,
    text: str,
    allows: Sequence["re.Pattern[str]"],  # noqa: F821
) -> Tuple[List[str], List[str]]:
    """Return (findings, advisories) for one file's text, line by line."""
    findings: List[str] = []
    advisories: List[str] = []
    for lineno, line in enumerate(text.splitlines(), start=1):
        if INLINE_ALLOW_MARKER in line:
            continue
        hit_kinds = [kind for kind, pattern in FINDING_PATTERNS if pattern.search(line)]
        if hit_kinds and not any(rule.search(rel) for rule in allows):
            findings.append(
                f"{rel}:{lineno}: [{','.join(hit_kinds)}] {line.strip()[:MAX_LINE_CHARS]}"
            )
            continue
        advisory_kinds = [kind for kind, pattern in ADVISORY_PATTERNS if pattern.search(line)]
        if advisory_kinds:
            advisories.append(
                f"{rel}:{lineno}: [{','.join(advisory_kinds)}] {line.strip()[:MAX_LINE_CHARS]}"
            )
    return findings, advisories


def scan_tree(
    root: str,
    exclude_dirs: Sequence[str],
    allows: Sequence["re.Pattern[str]"],  # noqa: F821
) -> Tuple[List[str], List[str], int]:
    findings: List[str] = []
    advisories: List[str] = []
    scanned = 0
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in exclude_dirs)
        for filename in sorted(filenames):
            absolute = os.path.join(dirpath, filename)
            rel = os.path.relpath(absolute, root)
            if is_binary(absolute):
                continue
            try:
                with open(absolute, "r", encoding="utf-8", errors="replace") as handle:
                    text = handle.read()
            except OSError:
                continue
            scanned += 1
            file_findings, file_advisories = scan_text(rel, text, allows)
            findings.extend(file_findings)
            advisories.extend(file_advisories)
    return findings, advisories, scanned


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="privacy_scan.py",
        description="Leak scan gate for the public-sync checklist (exit 0 clean / 1 findings).",
    )
    parser.add_argument("root", nargs="?", default=".", help="tree to scan (default: cwd)")
    parser.add_argument(
        "--exclude-dir",
        action="append",
        default=None,
        metavar="NAME",
        help="directory name to skip at any depth; repeatable (defaults: "
        + ", ".join(DEFAULT_EXCLUDE_DIRS)
        + ")",
    )
    parser.add_argument(
        "--allow",
        default=None,
        metavar="FILE",
        help="allow-regex file (one regex per line, matched against the "
        "report-relative path). Default: <root>/.privacy-allow when present.",
    )
    return parser.parse_args(argv)


def run(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    root = args.root
    if not os.path.isdir(root):
        print(f"usage error: not a directory: {root}", file=sys.stderr)
        return 2
    exclude_dirs = tuple(args.exclude_dir) if args.exclude_dir else DEFAULT_EXCLUDE_DIRS
    allows = load_allow_file(root, args.allow)
    findings, advisories, scanned = scan_tree(root, exclude_dirs, allows)
    for line in findings:
        print("FINDING " + line)
    for line in advisories:
        print("ADVISORY " + line)
    print(
        f"scanned {scanned} text files under {root}"
        f" (exclude-dir: {','.join(exclude_dirs)});"
        f" findings: {len(findings)}; advisories: {len(advisories)}"
    )
    if findings:
        print("RESULT: NOT CLEAN - findings must be fixed or allow-listed with a reason")
        return 1
    print("RESULT: CLEAN")
    return 0


def main(argv: Optional[Sequence[str]] = None) -> int:
    return run(argv)


if __name__ == "__main__":
    sys.exit(main())
