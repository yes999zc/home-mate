#!/usr/bin/env python3
"""Unit tests for tools/privacy_scan.py (stdlib unittest).

Run with: python3 -I tools/test_privacy_scan.py
"""

from __future__ import annotations

import os
import re
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import privacy_scan  # noqa: E402


class PatternBoundaryTest(unittest.TestCase):
    """The private-repo-name pattern is the checklist regex verbatim:
    home-mate-b([^o]|$) - 'home-mate-bootstrap-*' seed names must NOT hit."""

    def test_private_repo_name_matches(self):
        pattern = privacy_scan.FINDING_PATTERNS[0][1]
        for text in (
            "git clone https://github.com/yes999zc/home-mate-b.git",
            "see docs in home-mate-b/issues/141",
            "home-mate-b",               # end of line boundary ($)
            "home-mate-b.tar.xz",
            "xhome-mate-b:main",         # substring semantics, like grep
        ):
            self.assertIsNotNone(pattern.search(text), text)

    def test_private_repo_name_bootstrap_exclusion(self):
        pattern = privacy_scan.FINDING_PATTERNS[0][1]
        for text in (
            "home-mate-bootstrap-dot2-f-2026.11.14.tar.gz",
            "build/bootstrap/home-mate-bootstrap-r1",
            "seed home-mate-bootstrap",
        ):
            self.assertIsNone(pattern.search(text), text)

    def test_private_repo_name_is_case_sensitive(self):
        pattern = privacy_scan.FINDING_PATTERNS[0][1]
        self.assertIsNone(pattern.search("HOME-MATE-B"))

    def test_ip_and_path_patterns(self):
        kinds = dict(privacy_scan.FINDING_PATTERNS)
        self.assertIsNotNone(kinds["lan-ip"].search("core at 192.168.5.21:8930"))
        self.assertIsNone(kinds["lan-ip"].search("core at 192.168.6.21:8930"))
        self.assertIsNone(kinds["lan-ip"].search("core at 10.0.0.5:8930"))
        self.assertIsNotNone(kinds["tailscale-ip"].search("ts http://100.67.1.2/"))
        self.assertIsNone(kinds["tailscale-ip"].search("ts http://100.68.1.2/"))
        self.assertIsNotNone(kinds["local-user-path"].search("log in /Users/bakeyzhang/x"))
        self.assertIsNone(kinds["local-user-path"].search("log in /home/runner/work"))
        self.assertIsNotNone(kinds["private-doc-path"].search("see docs/MILESTONES.md"))
        self.assertIsNotNone(kinds["private-doc-path"].search("see docs/d/plan.md"))
        self.assertIsNotNone(kinds["private-doc-path"].search("see docs/archive/old.md"))
        self.assertIsNone(kinds["private-doc-path"].search("see docs/luna/PLAN.md"))

    def test_advisory_url_context(self):
        kind, pattern = privacy_scan.ADVISORY_PATTERNS[0]
        self.assertEqual(kind, "org-name-non-url")
        self.assertIsNone(pattern.search("https://github.com/yes999zc/home-mate"))
        self.assertIsNotNone(pattern.search("repository: yes999zc/private-repo"))
        self.assertIsNotNone(pattern.search("contact yes999zc for access"))


class ScanTreeTest(unittest.TestCase):
    def _tree(self, files):
        root = tempfile.mkdtemp(prefix="privacy-scan-test-")
        for rel, content in files.items():
            path = os.path.join(root, rel)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            mode = "wb" if isinstance(content, bytes) else "w"
            with open(path, mode, **({} if isinstance(content, bytes) else {"encoding": "utf-8"})) as handle:
                handle.write(content)
        return root

    def test_finding_and_exit_one(self):
        root = self._tree(
            {
                "leak.txt": "unit at 192.168.5.9\n",
                "clean.txt": "nothing here\n",
                "skipme/target/junk.txt": "home-mate-b leak inside excluded dir\n",
            }
        )
        try:
            findings, advisories, scanned = privacy_scan.scan_tree(
                root, privacy_scan.DEFAULT_EXCLUDE_DIRS, []
            )
            self.assertEqual(len(findings), 1)
            self.assertIn("leak.txt:1", findings[0])
            self.assertIn("lan-ip", findings[0])
            self.assertEqual(advisories, [])
            self.assertEqual(scanned, 2)
        finally:
            import shutil

            shutil.rmtree(root)

    def test_inline_allow_marker_suppresses(self):
        root = self._tree(
            {
                "ok.txt": "unit at 192.168.5.9  # privacy-scan: allow measured fleet doc\n",
            }
        )
        try:
            findings, _, _ = privacy_scan.scan_tree(
                root, privacy_scan.DEFAULT_EXCLUDE_DIRS, []
            )
            self.assertEqual(findings, [])
        finally:
            import shutil

            shutil.rmtree(root)

    def test_allow_file_regex_suppresses_whole_file(self):
        root = self._tree(
            {
                "runbook.md": "home-mate-b -> public repo mapping\n",
                "code.py": "home-mate-b literal\n",
            }
        )
        allow_path = os.path.join(root, ".privacy-allow")
        with open(allow_path, "w", encoding="utf-8") as handle:
            handle.write("# privacy-scan: allow mapping doc names repos by design\n")
            handle.write("^runbook\\.md$\n")
        try:
            allows = privacy_scan.compile_allows(allow_path)
            findings, _, _ = privacy_scan.scan_tree(
                root, privacy_scan.DEFAULT_EXCLUDE_DIRS, allows
            )
            self.assertEqual(len(findings), 1)
            self.assertTrue(findings[0].startswith("code.py:"))
        finally:
            import shutil

            shutil.rmtree(root)

    def test_binary_files_are_skipped(self):
        root = self._tree(
            {
                "asset.wav": b"\x00\x01home-mate-b" + b"\x00" * 32,
            }
        )
        try:
            findings, _, scanned = privacy_scan.scan_tree(
                root, privacy_scan.DEFAULT_EXCLUDE_DIRS, []
            )
            self.assertEqual(findings, [])
            self.assertEqual(scanned, 0)
        finally:
            import shutil

            shutil.rmtree(root)

    def test_advisory_does_not_fail_exit(self):
        root = self._tree(
            {
                "wiring.yml": "repository: yes999zc/some-private-repo\n",
            }
        )
        try:
            findings, advisories, _ = privacy_scan.scan_tree(
                root, privacy_scan.DEFAULT_EXCLUDE_DIRS, []
            )
            self.assertEqual(findings, [])
            self.assertEqual(len(advisories), 1)
        finally:
            import shutil

            shutil.rmtree(root)

    def test_run_exit_codes(self):
        clean = self._tree({"a.txt": "safe\n"})
        leaky = self._tree({"a.txt": "home-mate-b/issues/1\n"})
        bad_root = os.path.join(clean, "does-not-exist")
        try:
            self.assertEqual(privacy_scan.run([clean]), 0)
            self.assertEqual(privacy_scan.run([leaky]), 1)
            self.assertEqual(privacy_scan.run([bad_root]), 2)
        finally:
            import shutil

            shutil.rmtree(clean)
            shutil.rmtree(leaky)


if __name__ == "__main__":
    unittest.main()
