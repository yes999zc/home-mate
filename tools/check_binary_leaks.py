#!/usr/bin/env python3
"""Binary local-path & private-repo leak scanner for shipped Home Mate artifacts.

Avoids `set -o pipefail` + `grep -q` SIGPIPE bypasses by scanning binary payloads directly in Python,
while avoiding false positives on legitimate API routes such as `/api/v0/config/services/home/test`.
"""
import argparse
import os
import re
import sys

# ASCII printable run extractor (4+ printable chars)
PRINTABLE_RE = re.compile(rb"[\x20-\x7e]{4,}")

# Patterns that must never appear in shipped binaries:
# 1. macOS developer paths: /Users/<name>/
# 2. Linux developer/runner home paths: /home/<name>/ (excluding `/services/home/` API routes)
# 3. Private repository identifiers (suffix "-b" private repo names)
USERS_PATH_RE = re.compile(r"/Users/[A-Za-z0-9._-]+/")
PRIVATE_REPO_RE = re.compile(r"home-mate(?:-device-gateway)?-b(?![a-z0-9])", re.IGNORECASE)


def scan_bytes(data: bytes, extra_forbidden=None):
    hits = []
    extra = [s for s in (extra_forbidden or []) if s and len(s) >= 5]
    for m in PRINTABLE_RE.finditer(data):
        text = m.group(0).decode("ascii", errors="ignore")
        if USERS_PATH_RE.search(text):
            hits.append(("macos_users_path", text))
            continue
        # Scan all `/home/<seg>/` occurrences while ignoring `/services/home/<seg>` routes
        # and mid-path segments like `foo/home/bar/`, while still catching `file:///home/...`
        # and `//home/...`.
        for hm in re.finditer(r"/home/[A-Za-z0-9._-]+/", text):
            prefix = text[: hm.start()]
            if prefix.endswith("/services") or prefix.endswith("services"):
                continue
            if hm.start() == 0 or not re.match(r"[A-Za-z0-9_.-]", text[hm.start() - 1]):
                hits.append(("linux_home_path", text))
                break
        else:
            if PRIVATE_REPO_RE.search(text):
                hits.append(("private_repo_ref", text))
                continue
            for token in extra:
                if token in text:
                    hits.append(("workspace_token", text))
                    break
        if len(hits) >= 20:
            break
    return hits


def scan_file(path: str, extra_forbidden=None):
    with open(path, "rb") as f:
        data = f.read()
    return scan_bytes(data, extra_forbidden=extra_forbidden)


def main() -> int:
    ap = argparse.ArgumentParser(description="Verify zero local path / private repo leaks in a binary")
    ap.add_argument("binary", help="Path to binary artifact to inspect")
    ap.add_argument(
        "--workspace-root",
        default="",
        help="Optional workspace root path; its basename (if distinct from hm-core/home-mate) is also checked",
    )
    args = ap.parse_args()

    if not os.path.isfile(args.binary):
        print(f"ERROR: Binary file not found: {args.binary}", file=sys.stderr)
        return 2

    extra = []
    if args.workspace_root:
        ws = os.path.abspath(args.workspace_root)
        base = os.path.basename(ws.rstrip("/"))
        if base and base not in ("hm-core", "home-mate", "workspace", "src", "app"):
            extra.append(base)
        extra.append(ws)

    hits = scan_file(args.binary, extra_forbidden=extra)
    if hits:
        print(f"ERROR: Local path / private repo leak detected in {args.binary} ({len(hits)} hit(s)):", file=sys.stderr)
        for kind, sample in hits[:10]:
            print(f"  [{kind}] {sample[:160]}", file=sys.stderr)
        return 1
    print(f"PASS: Binary leak scan clean ({args.binary}).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
