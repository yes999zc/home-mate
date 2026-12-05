#!/usr/bin/env python3
"""Unit tests for tools/fleet_wake_probe.py (stdlib unittest only).

Run: python3 -I tools/test_fleet_wake_probe.py

Covers: percentile math, gate decision rules, dry-run safety (zero POSTs),
token handling (missing file -> clean error; token values never surface in
output or result.json), target resolution, and the exchange-fidelity vs
admission-path measurement split. All HTTP goes through an injected fake
transport; no test touches the network beyond loopback refusals.
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import fleet_wake_probe as fwp  # noqa: E402

R1_URL = "http://192.0.2.21:8930"
R1_TOKEN = "R1TOKEN-never-print-me"
TARGET_ID = "dot2-d"
TARGET_URL = "http://192.0.2.115:8930"
TARGET_TOKEN = "DOT2DTOKEN-never-print-me"
WAKE_URL = TARGET_URL + fwp.WAKE_PATH


class FakeTransport:
    """Route-table transport: records every call, answers from a table."""

    def __init__(self, routes=None):
        # routes: list of (method, url_prefix, (status, payload, elapsed_ms))
        self.routes = list(routes or [])
        self.calls = []

    def __call__(self, method, url, token, body, timeout_s):
        self.calls.append(
            {"method": method, "url": url, "token": token, "body": body}
        )
        for m, prefix, resp in self.routes:
            if m == method and url.startswith(prefix):
                return resp
        raise fwp.TransportError(f"no route for {method} {url}")

    def posts(self):
        return [c for c in self.calls if c["method"] == "POST"]


def make_runner(tmp_dir, transport, r1_token=R1_TOKEN):
    return fwp.ProbeRunner(
        r1_url=R1_URL,
        r1_token=r1_token,
        transport=transport,
        token_dir=str(tmp_dir),
    )


def write_token(tmp_dir, name, value):
    p = pathlib.Path(tmp_dir) / name
    p.write_text(value + "\n", encoding="utf-8")
    p.chmod(0o600)
    return p


def standard_routes():
    return [
        (
            "GET",
            R1_URL + fwp.STATUS_PATH,
            (
                200,
                {
                    "core_id": "r1-core",
                    "build": {"id": "build-abc", "version": "0.6.0"},
                    "version": "0.6.0",
                    "gateway": {"devices": [{"stable_id": "r1-dev-1"}]},
                },
                3.0,
            ),
        ),
        (
            "GET",
            R1_URL + fwp.FLEET_PATH,
            (
                200,
                {
                    "self_id": "r1",
                    "nodes": [
                        {"id": TARGET_ID, "base_url": TARGET_URL, "token_set": True}
                    ],
                },
                2.0,
            ),
        ),
        (
            "GET",
            TARGET_URL + fwp.STATUS_PATH,
            (200, {"build": {"id": "peer-build"}, "gateway": {"devices": []}}, 4.0),
        ),
    ]


# ---------------------------------------------------------------------------
# Pure math and rules
# ---------------------------------------------------------------------------


class TestPercentileMath(unittest.TestCase):
    def test_known_four_sample_array(self):
        v = [10.0, 20.0, 30.0, 40.0]
        self.assertEqual(fwp.percentile(v, 0), 10.0)
        self.assertEqual(fwp.percentile(v, 50), 20.0)  # lower median, nearest rank
        self.assertEqual(fwp.percentile(v, 95), 40.0)
        self.assertEqual(fwp.percentile(v, 99), 40.0)
        self.assertEqual(fwp.percentile(v, 100), 40.0)

    def test_single_sample(self):
        self.assertEqual(fwp.percentile([7.0], 50), 7.0)
        self.assertEqual(fwp.percentile([7.0], 99), 7.0)

    def test_sorts_internally(self):
        self.assertEqual(fwp.percentile([40.0, 10.0, 30.0, 20.0], 50), 20.0)

    def test_hundred_samples_nearest_rank(self):
        v = [float(i) for i in range(1, 101)]
        self.assertEqual(fwp.percentile(v, 50), 50.0)
        self.assertEqual(fwp.percentile(v, 95), 95.0)
        self.assertEqual(fwp.percentile(v, 99), 99.0)

    def test_empty_raises(self):
        with self.assertRaises(ValueError):
            fwp.percentile([], 50)

    def test_out_of_range_pct_raises(self):
        with self.assertRaises(ValueError):
            fwp.percentile([1.0], -1)
        with self.assertRaises(ValueError):
            fwp.percentile([1.0], 100.5)


class TestSummarize(unittest.TestCase):
    def test_basic_block(self):
        s = fwp.summarize([10.0, 20.0, 30.0, 40.0], errors=1)
        self.assertEqual(s["count"], 5)
        self.assertEqual(s["measured"], 4)
        self.assertEqual(s["errors"], 1)
        self.assertAlmostEqual(s["error_rate"], 0.2)
        self.assertEqual(s["p50_ms"], 20.0)
        self.assertEqual(s["p95_ms"], 40.0)
        self.assertEqual(s["max_ms"], 40.0)
        self.assertEqual(s["mean_ms"], 25.0)

    def test_empty_block(self):
        s = fwp.summarize([], errors=0)
        self.assertEqual(s["count"], 0)
        self.assertEqual(s["error_rate"], 0.0)
        self.assertNotIn("p50_ms", s)


class TestGateDecision(unittest.TestCase):
    @staticmethod
    def good(n=200):
        s = fwp.summarize([20.0 + (i % 7) for i in range(n)], errors=0)
        s.update(synthetic=False, gate_eligible=True)
        return s

    def test_all_clear_is_go(self):
        verdict, reasons = fwp.gate_decision({"dot2-d": self.good()})
        self.assertEqual(verdict, "GO")
        self.assertEqual(reasons, [])

    def test_go_requires_every_target(self):
        bad = self.good()
        bad["p95_ms"] = 79.0  # under the budget but not clearly below
        verdict, reasons = fwp.gate_decision({"a": self.good(), "b": bad})
        self.assertEqual(verdict, "NO-GO")
        self.assertTrue(any("b:" in r and "p95" in r for r in reasons))

    def test_p99_over_budget_blocks(self):
        s = self.good()
        s["p99_ms"] = 81.0
        verdict, reasons = fwp.gate_decision({"a": s})
        self.assertEqual(verdict, "NO-GO")
        self.assertTrue(any("p99" in r for r in reasons))

    def test_errors_block(self):
        s = self.good()
        s["errors"] = 1
        s["error_rate"] = 0.001
        verdict, reasons = fwp.gate_decision({"a": s})
        self.assertEqual(verdict, "NO-GO")
        self.assertTrue(any("probe errors" in r for r in reasons))

    def test_too_few_probes_block(self):
        s = self.good(n=50)
        verdict, reasons = fwp.gate_decision({"a": s})
        self.assertEqual(verdict, "NO-GO")
        self.assertTrue(any("measured probes" in r for r in reasons))

    def test_synthetic_only_never_gates(self):
        s = fwp.summarize([10.0, 11.0], errors=0)
        s["synthetic"] = True
        verdict, reasons = fwp.gate_decision({"a": s})
        self.assertEqual(verdict, "NO-GO")
        self.assertTrue(any("no real" in r for r in reasons))

    def test_admission_path_is_baseline_only(self):
        s = self.good()
        s["gate_eligible"] = False
        verdict, reasons = fwp.gate_decision({"a": s})
        self.assertEqual(verdict, "NO-GO")
        self.assertTrue(any("admission-path" in r for r in reasons))

    def test_skipped_target_blocks(self):
        verdict, reasons = fwp.gate_decision({"a": self.good(), "b": {"skipped": True}})
        self.assertEqual(verdict, "NO-GO")
        self.assertTrue(any("b: skipped" in r for r in reasons))


class TestParseTargetsArg(unittest.TestCase):
    def test_none_and_all_mean_everything(self):
        self.assertIsNone(fwp.parse_targets_arg(None))
        self.assertIsNone(fwp.parse_targets_arg(""))
        self.assertIsNone(fwp.parse_targets_arg("all"))
        self.assertIsNone(fwp.parse_targets_arg("ALL"))

    def test_comma_space_semicolon_split_and_dedupe(self):
        self.assertEqual(
            fwp.parse_targets_arg("dot2-d, lx06;dot2-d"), ["dot2-d", "lx06"]
        )


class TestResolveTargets(unittest.TestCase):
    def test_fleet_edges_win_with_base_url(self):
        nodes = [{"id": "dot2-d", "base_url": TARGET_URL + "/", "token_set": True}]
        targets = fwp.resolve_targets(nodes, [], None)
        self.assertEqual(len(targets), 1)
        self.assertEqual(targets[0]["base_url"], TARGET_URL)
        self.assertEqual(targets[0]["source"], "fleet")
        self.assertTrue(targets[0]["token_set"])

    def test_devices_fallback_has_no_address(self):
        targets = fwp.resolve_targets([], ["r1-dev-1"], None)
        self.assertEqual(targets[0]["source"], "devices")
        self.assertIsNone(targets[0]["base_url"])

    def test_fleet_id_not_duplicated_by_devices(self):
        targets = fwp.resolve_targets(
            [{"id": "x", "base_url": "http://x:8930"}], ["x"], None
        )
        self.assertEqual([t["id"] for t in targets], ["x"])
        self.assertEqual(targets[0]["source"], "fleet")

    def test_wanted_filter(self):
        nodes = [
            {"id": "a", "base_url": "http://a:8930"},
            {"id": "b", "base_url": "http://b:8930"},
        ]
        targets = fwp.resolve_targets(nodes, [], ["b"])
        self.assertEqual([t["id"] for t in targets], ["b"])

    def test_unknown_wanted_raises_cleanly(self):
        with self.assertRaises(fwp.ProbeError) as ctx:
            fwp.resolve_targets([], ["a"], ["nope"])
        self.assertIn("nope", str(ctx.exception))
        self.assertIn("a", str(ctx.exception))


class TestBuildClaim(unittest.TestCase):
    def test_shape_targets_the_device(self):
        claim = fwp.build_claim("dot2-d", 1_234_567_890)
        self.assertEqual(claim["device"], "dot2-d")
        self.assertEqual(claim["heard_ms"], 1_234_567_890)
        self.assertEqual(claim["sent_at_ms"], 1_234_567_890)
        self.assertNotIn("rms_dbfs", claim)  # can never win on loudness


# ---------------------------------------------------------------------------
# Safety: dry-run and token handling
# ---------------------------------------------------------------------------


class TestDryRunSafety(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        write_token(self.tmp.name, f"{TARGET_ID}.token", TARGET_TOKEN)
        self.token_path = write_token(self.tmp.name, "r1-standalone.token", R1_TOKEN)
        self.transport = FakeTransport(standard_routes())
        self.runner = make_runner(self.tmp.name, self.transport)

    def tearDown(self):
        self.tmp.cleanup()

    def test_dry_run_issues_zero_posts(self):
        result = self.runner.run(
            real=False, targets_filter=None, count=5, interval_ms=0
        )
        self.assertEqual(self.runner.post_count, 0)
        self.assertEqual(self.transport.posts(), [])
        self.assertTrue(all(c["method"] == "GET" for c in self.transport.calls))
        self.assertEqual(result["mode"], "dry-run")
        self.assertTrue(result["synthetic"])

    def test_dry_run_probes_are_synthetic_and_gate_is_no_go(self):
        result = self.runner.run(
            real=False, targets_filter=[TARGET_ID], count=500, interval_ms=0
        )
        for probe in result["probes"]:
            self.assertTrue(probe["synthetic"])
        summary = result["summary"]["per_target"][TARGET_ID]
        self.assertTrue(summary["synthetic"])
        self.assertEqual(result["gate"]["verdict"], "NO-GO")
        self.assertFalse(result["real_measurement_present"])

    def test_dry_run_lists_exchange_fidelity_path(self):
        result = self.runner.run(real=False, targets_filter=None, count=1, interval_ms=0)
        row = result["targets"][0]
        self.assertEqual(row["path"], "exchange-fidelity")
        self.assertEqual(row["reachability"], "ok")

    def test_tokens_never_surface_in_result_or_report(self):
        result = self.runner.run(real=False, targets_filter=None, count=3, interval_ms=0)
        blob = json.dumps(result) + fwp.render_report(result)
        self.assertNotIn(R1_TOKEN, blob)
        self.assertNotIn(TARGET_TOKEN, blob)

    def test_calls_carry_tokens_but_only_to_their_own_core(self):
        self.runner.run(real=False, targets_filter=[TARGET_ID], count=1, interval_ms=0)
        get_calls = self.transport.calls
        r1_gets = [c for c in get_calls if c["url"].startswith(R1_URL)]
        target_gets = [c for c in get_calls if c["url"].startswith(TARGET_URL)]
        self.assertTrue(r1_gets and all(c["token"] == R1_TOKEN for c in r1_gets))
        self.assertTrue(target_gets and all(c["token"] == TARGET_TOKEN for c in target_gets))


class TestRealModeBehaviour(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        write_token(self.tmp.name, f"{TARGET_ID}.token", TARGET_TOKEN)
        write_token(self.tmp.name, "r1-standalone.token", R1_TOKEN)

    def tearDown(self):
        self.tmp.cleanup()

    def test_real_posts_go_to_peer_with_its_own_token(self):
        transport = FakeTransport(standard_routes())
        transport.routes.append(("POST", TARGET_URL, (200, {"state": "no_round"}, 25.0)))
        runner = make_runner(self.tmp.name, transport)
        result = runner.run(real=True, targets_filter=[TARGET_ID], count=3, interval_ms=0)
        self.assertEqual(runner.post_count, 3)
        posts = transport.posts()
        self.assertTrue(all(p["url"] == WAKE_URL for p in posts))
        self.assertTrue(all(p["token"] == TARGET_TOKEN for p in posts))
        self.assertFalse(result["synthetic"])
        summary = result["summary"]["per_target"][TARGET_ID]
        self.assertTrue(summary["gate_eligible"])
        self.assertEqual(summary["measured"], 3)

    def test_real_http_401_counts_as_error(self):
        transport = FakeTransport(standard_routes())
        transport.routes.append(("POST", TARGET_URL, (401, None, 9.0)))
        runner = make_runner(self.tmp.name, transport)
        result = runner.run(real=True, targets_filter=[TARGET_ID], count=2, interval_ms=0)
        summary = result["summary"]["per_target"][TARGET_ID]
        self.assertEqual(summary["errors"], 2)
        self.assertEqual(result["gate"]["verdict"], "NO-GO")
        self.assertTrue(any("probe errors" in r for r in result["gate"]["reasons"]))

    def test_missing_per_target_token_skips_instead_of_misauthenticating(self):
        (pathlib.Path(self.tmp.name) / f"{TARGET_ID}.token").unlink()
        transport = FakeTransport(standard_routes())
        runner = make_runner(self.tmp.name, transport)
        result = runner.run(real=True, targets_filter=[TARGET_ID], count=2, interval_ms=0)
        self.assertEqual(runner.post_count, 0)
        row = result["targets"][0]
        self.assertTrue(row["skipped"])
        self.assertIn("skipped", result["summary"]["per_target"][TARGET_ID])
        self.assertEqual(result["gate"]["verdict"], "NO-GO")

    def test_devices_fallback_is_admission_path_not_gate_eligible(self):
        routes = [r for r in standard_routes() if r[1] != R1_URL + fwp.FLEET_PATH]
        routes.append(
            (
                "GET",
                R1_URL + fwp.DEVICES_PATH,
                (
                    200,
                    {"gateway": {"devices": [{"stable_id": "r1-dev-1", "online": True}]}},
                    3.0,
                ),
            )
        )
        transport = FakeTransport(routes)
        transport.routes.append(("POST", R1_URL, (200, {"state": "no_round"}, 30.0)))
        runner = make_runner(self.tmp.name, transport)
        result = runner.run(real=True, targets_filter=["r1-dev-1"], count=2, interval_ms=0)
        row = result["targets"][0]
        self.assertEqual(row["path"], "admission-path")
        posts = transport.posts()
        self.assertTrue(all(p["url"] == R1_URL + fwp.WAKE_PATH for p in posts))
        self.assertTrue(all(p["token"] == R1_TOKEN for p in posts))
        summary = result["summary"]["per_target"]["r1-dev-1"]
        self.assertFalse(summary["gate_eligible"])
        self.assertEqual(result["gate"]["verdict"], "NO-GO")
        self.assertTrue(any("admission-path" in r for r in result["gate"]["reasons"]))

    def test_claim_body_names_the_target(self):
        transport = FakeTransport(standard_routes())
        transport.routes.append(("POST", TARGET_URL, (200, {"state": "no_round"}, 25.0)))
        runner = make_runner(self.tmp.name, transport)
        runner.run(real=True, targets_filter=[TARGET_ID], count=1, interval_ms=0)
        body = transport.posts()[0]["body"]
        self.assertEqual(body["device"], TARGET_ID)
        self.assertNotIn("rms_dbfs", body)


class TestTokenHandling(unittest.TestCase):
    def test_missing_file_is_a_clean_error_naming_only_the_path(self):
        with self.assertRaises(fwp.ProbeError) as ctx:
            fwp.load_token("/nonexistent/dir/x.token")
        self.assertIn("/nonexistent/dir/x.token", str(ctx.exception))

    def test_empty_file_is_a_clean_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = pathlib.Path(tmp) / "empty.token"
            p.write_text("   \n", encoding="utf-8")
            with self.assertRaises(fwp.ProbeError) as ctx:
                fwp.load_token(str(p))
            self.assertIn("empty", str(ctx.exception))

    def test_unreadable_file_is_a_clean_error(self):
        if os.geteuid() == 0:
            self.skipTest("running as root: chmod 000 does not block reads")
        with tempfile.TemporaryDirectory() as tmp:
            p = pathlib.Path(tmp) / "locked.token"
            p.write_text("secret-value\n", encoding="utf-8")
            p.chmod(0o000)
            try:
                with self.assertRaises(fwp.ProbeError) as ctx:
                    fwp.load_token(str(p))
                self.assertNotIn("secret-value", str(ctx.exception))
            finally:
                p.chmod(0o600)

    def test_token_value_stripped_and_secret(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = write_token(tmp, "unit.token", "  ABCDEF  ")
            self.assertEqual(fwp.load_token(str(p)), "ABCDEF")

    def test_missing_token_at_main_is_exit2_without_secrets_or_traceback(self):
        with tempfile.TemporaryDirectory() as tmp:
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = fwp.main(
                    [
                        "--r1-url",
                        "http://127.0.0.1:9",
                        "--token-file",
                        str(pathlib.Path(tmp) / "nope.token"),
                        "--out",
                        str(pathlib.Path(tmp) / "res"),
                    ]
                )
            self.assertEqual(code, 2)
            self.assertNotIn("Traceback", err.getvalue())
            self.assertIn("nope.token", err.getvalue())

    def test_unreachable_core_is_a_clean_setup_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            tok = write_token(tmp, "r1-standalone.token", R1_TOKEN)
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = fwp.main(
                    [
                        "--r1-url",
                        "http://127.0.0.1:9",  # discard port: connection refused
                        "--token-file",
                        str(tok),
                        "--out",
                        str(pathlib.Path(tmp) / "res"),
                        "--targets",
                        "all",
                        "--count",
                        "1",
                    ]
                )
            self.assertEqual(code, 2)
            self.assertNotIn(R1_TOKEN, out.getvalue() + err.getvalue())

    def test_contradictory_mode_flags_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            tok = write_token(tmp, "r1-standalone.token", R1_TOKEN)
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = fwp.main(
                    [
                        "--r1-url",
                        "http://127.0.0.1:9",
                        "--token-file",
                        str(tok),
                        "--dry-run",
                        "--i-know-speakers-will-sound",
                        "--out",
                        str(pathlib.Path(tmp) / "res"),
                    ]
                )
            self.assertEqual(code, 2)
            self.assertIn("contradictory", err.getvalue())


class TestHelpDocumentsSafety(unittest.TestCase):
    def test_help_warns_that_speakers_beep_and_dry_run_is_default(self):
        parser = fwp.build_parser()
        self.assertIn("speakers beep", parser.epilog)
        self.assertIn("--i-know-speakers-will-sound", parser.epilog)
        loud = [a for a in parser._actions if a.dest == "i_know_speakers_will_sound"]
        self.assertTrue(loud and "beep" in loud[0].help)


if __name__ == "__main__":
    unittest.main(verbosity=2)
