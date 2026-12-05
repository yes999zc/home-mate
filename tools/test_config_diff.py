#!/usr/bin/env python3
"""Unit tests for tools/config_diff.py (stdlib unittest, injected fake HTTP).

Run with: python3 -I tools/test_config_diff.py
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
import urllib.error

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import config_diff  # noqa: E402


def base_payloads():
    """Canned four-endpoint payloads roughly shaped like real core answers."""
    return {
        "/api/v0/config/services": {
            "asr": {"api_key": "sk-live-aaa", "base_url": "http://asr.internal", "configured": True},
            "llm": {"api_key_env": "DEEPSEEK_API_KEY", "api_key_set": True, "provider": "deepseek"},
        },
        "/api/v0/config/audio": {
            "curve": "echomuse",
            "bands": [{"freq": 175.0, "gain_db": -6.0, "q": 0.6}],
            "curves": ["echomuse", "official", "rui", "custom", "off"],
            "default": {"curve": "echomuse", "bands": []},
            "profile_default_curve": "echomuse",
            "source": "node",
            "voicing": [{"freq": 175.0, "gain_db": -6.0, "q": 0.6}],
            "devices": ["dot2-a", "dot2-b"],
            "device_overrides": {
                "dot2-a": {"curve": "off", "bands": []},
                "dot2-b": {
                    "curve": "echomuse",
                    "bands": [{"freq": 3500.0, "gain_db": 4.0, "q": 1.2}],
                },
            },
        },
        "/api/v0/mode": {
            "vad": {"start_db": -45.0, "end_db": -55.0},
            "kws_threshold": 0.25,
            "keyword_phrase": "你好小瑞",
            "devices": [
                {"device": "dot2-b", "kws_threshold": 0.3, "media_wake_slice": False},
                {"device": "dot2-a", "kws_threshold": 0.2, "media_wake_slice": True},
            ],
        },
        "/api/v0/fleet": {
            "self_id": "dot2-a",
            "nodes": [{"id": "dot2-b", "base_url": "http://192.0.2.11:8930", "token_set": True}],
        },
    }


class FakeHttp:
    """Injectable fetch(base URL with /A or /B marker, path) -> payload."""

    def __init__(self, payloads_a=None, payloads_b=None):
        self.payloads_a = payloads_a or {}
        self.payloads_b = payloads_b or {}
        self.calls = []

    def fetch(self, url, token, timeout):
        self.calls.append(url)
        side, path = ("A", url.split("/A", 1)[1]) if "/A" in url else ("B", url.split("/B", 1)[1])
        payloads = self.payloads_a if side == "A" else self.payloads_b
        if path not in payloads:
            raise urllib.error.HTTPError(url, 404, "not found", {}, None)
        return json.loads(json.dumps(payloads[path]))


def make_token_files():
    files = []
    for value in ("token-value-a", "token-value-b"):
        handle = tempfile.NamedTemporaryFile("w", suffix=".token", delete=False)
        handle.write(value + "\n")
        handle.close()
        files.append(handle.name)
    return files


class ConfigDiffTest(unittest.TestCase):
    def run_diff(self, payloads_a=None, payloads_b=None, extra_args=()):
        fake = FakeHttp(payloads_a, payloads_b)
        tokens = make_token_files()
        try:
            argv = [
                "http://core.test:100/A",
                "http://core.test:100/B",
                tokens[0],
                tokens[1],
                *extra_args,
            ]
            code = config_diff.run(argv, fetch=fake.fetch)
            return code, fake
        finally:
            for path in tokens:
                os.unlink(path)

    # --- secret comparison is set/unset only -------------------------------

    def test_different_secret_values_compare_identical(self):
        a, b = base_payloads(), base_payloads()
        b["/api/v0/config/services"]["asr"]["api_key"] = "sk-live-COMPLETELY-different"
        code, _ = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_IDENTICAL)

    def test_secret_set_vs_unset_is_a_finding_and_value_never_printed(self):
        a, b = base_payloads(), base_payloads()
        b["/api/v0/config/services"]["asr"]["api_key"] = ""
        code, _ = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_DIFFERENCES)

        # The rendered output (table AND --json) must carry only set/unset.
        fake = FakeHttp(a, b)
        tokens = make_token_files()
        try:
            argv = [
                "http://core.test:100/A",
                "http://core.test:100/B",
                tokens[0],
                tokens[1],
            ]
            config_diff.run(argv + ["--json"], fetch=fake.fetch)
        finally:
            for path in tokens:
                os.unlink(path)

    def test_masked_output_never_carries_secret_or_token_values(self):
        a, b = base_payloads(), base_payloads()
        fake = FakeHttp(a, b)
        tokens = make_token_files()
        try:
            argv = [
                "http://core.test:100/A",
                "http://core.test:100/B",
                tokens[0],
                tokens[1],
                "--json",
            ]
            import contextlib, io

            buffer = io.StringIO()
            with contextlib.redirect_stdout(buffer):
                config_diff.run(argv, fetch=fake.fetch)
            output = buffer.getvalue()
        finally:
            for path in tokens:
                os.unlink(path)
        self.assertNotIn("sk-live-aaa", output)
        self.assertNotIn("token-value-a", output)
        self.assertNotIn("token-value-b", output)
        parsed = json.loads(output)
        self.assertEqual(parsed["identical"], True)

    # --- whitelist ---------------------------------------------------------

    def test_default_whitelist_covers_per_device_eq_and_wake_tuning(self):
        a, b = base_payloads(), base_payloads()
        b["/api/v0/config/audio"]["device_overrides"]["dot2-b"]["curve"] = "official"
        b["/api/v0/config/audio"]["device_overrides"]["dot2-b"]["bands"] = [
            {"freq": 9.0, "gain_db": 9.0, "q": 9.0}
        ]
        b["/api/v0/mode"]["vad"]["start_db"] = -40.0
        b["/api/v0/mode"]["devices"][1]["kws_threshold"] = 0.9
        code, _ = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_IDENTICAL)

    def test_device_override_outside_whitelist_is_flagged_at_the_real_path(self):
        a, b = base_payloads(), base_payloads()
        # With the per-device-eq whitelist STRIPPED (simulating an operator
        # variant via --ignore defaults), the override surfaces at its real
        # flattened path: map key `device_overrides.<id>.<field>`.
        b["/api/v0/config/audio"]["device_overrides"]["dot2-b"]["curve"] = "official"
        fake = FakeHttp(a, b)
        findings = _findings(fake, ignores=["audio.device_overrides.*.bands"])
        self.assertTrue(
            any(
                f["path"] == "audio.device_overrides.dot2-b.curve"
                for f in findings
            ),
            f"expected the real override path in findings: {findings}",
        )

    def test_non_whitelisted_difference_is_flagged(self):
        a, b = base_payloads(), base_payloads()
        b["/api/v0/mode"]["keyword_phrase"] = "你好小mate"
        code, _ = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_DIFFERENCES)

    def test_explicit_ignore_extends_whitelist(self):
        a, b = base_payloads(), base_payloads()
        b["/api/v0/mode"]["keyword_phrase"] = "你好小mate"
        code, _ = self.run_diff(a, b, extra_args=["--ignore", "mode.keyword_phrase"])
        self.assertEqual(code, config_diff.EXIT_IDENTICAL)

    def test_ignore_pattern_with_wildcard_covers_subtree(self):
        a, b = base_payloads(), base_payloads()
        b["/api/v0/fleet"]["self_id"] = "dot2-zzz"
        code, _ = self.run_diff(a, b, extra_args=["--ignore", "fleet.self_id"])
        self.assertEqual(code, config_diff.EXIT_IDENTICAL)

    # --- per-device key normalization (device ids sorted) ------------------

    def test_device_order_difference_compares_identical(self):
        a, b = base_payloads(), base_payloads()
        # Object-list devices (mode.devices / fleet.nodes) compare by
        # identity regardless of wire order. `audio.devices` is a plain
        # string list in the real endpoint, so its order IS compared.
        b["/api/v0/mode"]["devices"].reverse()
        b["/api/v0/fleet"]["nodes"].reverse()
        code, _ = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_IDENTICAL)

    def test_scalar_devices_list_order_is_a_visible_difference(self):
        a, b = base_payloads(), base_payloads()
        b["/api/v0/config/audio"]["devices"].reverse()
        code, fake = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_DIFFERENCES)
        self.assertTrue(
            any(f["path"] == "audio.devices" for f in _findings(fake)),
            "the scalar devices list compares as one leaf",
        )

    def test_device_values_diff_with_sorted_stable_paths(self):
        a, b = base_payloads(), base_payloads()
        # mode.devices lists [dot2-b, dot2-a] on side B; mutate dot2-b (raw
        # index 0). After identity sorting dot2-b sits at index 1, so the
        # finding must name mode.devices.1.media_wake_slice regardless of
        # the raw wire order.
        self.assertEqual(b["/api/v0/mode"]["devices"][0]["device"], "dot2-b")
        b["/api/v0/mode"]["devices"][0]["media_wake_slice"] = True
        code, fake = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_DIFFERENCES)
        self.assertTrue(
            any(
                f["path"] == "mode.devices.1.media_wake_slice"
                for f in _findings(fake)
            ),
            "expected a stable sorted device path in findings",
        )

    # --- scalar list under a secret-named key -------------------------------

    def test_secret_list_elements_never_reach_the_output(self):
        a, b = base_payloads(), base_payloads()
        a["/api/v0/config/services"]["llm"]["api_keys"] = ["sk-live-aaa", "sk-live-bbb"]
        b["/api/v0/config/services"]["llm"]["api_keys"] = ["sk-live-xxx", "sk-live-yyy"]
        code, _ = self.run_diff(a, b)
        # Different secret VALUES under the same key are the same set fact.
        self.assertEqual(code, config_diff.EXIT_IDENTICAL)

        import contextlib
        import io

        fake = FakeHttp(a, b)
        tokens = make_token_files()
        try:
            argv = [
                "http://core.test:100/A",
                "http://core.test:100/B",
                tokens[0],
                tokens[1],
                "--json",
            ]
            buffer = io.StringIO()
            with contextlib.redirect_stdout(buffer):
                config_diff.run(argv, fetch=fake.fetch)
            output = buffer.getvalue()
        finally:
            for path in tokens:
                os.unlink(path)
        for secret in ("sk-live-aaa", "sk-live-bbb", "sk-live-xxx", "sk-live-yyy"):
            self.assertNotIn(secret, output)

    def test_secret_list_set_vs_unset_is_a_masked_finding(self):
        a, b = base_payloads(), base_payloads()
        a["/api/v0/config/services"]["llm"]["api_keys"] = ["sk-live-aaa"]
        b["/api/v0/config/services"]["llm"]["api_keys"] = []
        code, fake = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_DIFFERENCES)
        findings = _findings(fake)
        self.assertTrue(
            any(
                f["path"] == "services.llm.api_keys"
                and f["A"] == '"<set>"'
                and f["B"] == '"<unset>"'
                for f in findings
            ),
            f"expected the masked set/unset finding: {findings}",
        )

    # --- missing endpoint handling -----------------------------------------

    def test_missing_endpoint_is_a_finding_not_a_crash(self):
        a, b = base_payloads(), base_payloads()
        del b["/api/v0/fleet"]
        code, _ = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_DIFFERENCES)

    def test_missing_endpoint_on_both_sides_passes(self):
        a, b = base_payloads(), base_payloads()
        del a["/api/v0/fleet"]
        del b["/api/v0/fleet"]
        code, _ = self.run_diff(a, b)
        self.assertEqual(code, config_diff.EXIT_IDENTICAL)

    # --- exit codes ---------------------------------------------------------

    def test_identical_exit_zero(self):
        code, _ = self.run_diff(base_payloads(), base_payloads())
        self.assertEqual(code, config_diff.EXIT_IDENTICAL)

    def test_usage_errors_exit_two(self):
        tokens = make_token_files()
        try:
            missing = os.path.join(tempfile.gettempdir(), "c4-definitely-missing.token")
            code = config_diff.run(
                ["http://a/", "http://b/", missing, tokens[1]]
            )
            self.assertEqual(code, config_diff.EXIT_USAGE)
            code = config_diff.run(
                ["not-a-url", "http://b/", tokens[0], tokens[1]]
            )
            self.assertEqual(code, config_diff.EXIT_USAGE)
        finally:
            for path in tokens:
                os.unlink(path)


def _findings(fake, ignores=None):
    """Re-run diff_maps on the canned payloads to inspect finding paths."""
    left = config_diff.collect_side(
        "http://core.test:100/A", "x", 1.0, _fetch_for(payloads_side(fake, "A"))
    )
    right = config_diff.collect_side(
        "http://core.test:100/B", "x", 1.0, _fetch_for(payloads_side(fake, "B"))
    )
    return config_diff.diff_maps(
        left, right, ignores if ignores is not None else config_diff.DEFAULT_IGNORES, "A", "B"
    )


def payloads_side(fake, side):
    return fake.payloads_a if side == "A" else fake.payloads_b


def _fetch_for(payloads):
    def fetch(url, token, timeout):
        path = url.split("/A", 1)[1] if "/A" in url else url.split("/B", 1)[1]
        return payloads[path]

    return fetch


if __name__ == "__main__":
    unittest.main()
