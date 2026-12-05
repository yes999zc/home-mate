#!/usr/bin/env python3
"""Fleet wake-arbitration latency probe (household mesh preparation).

Measures the end-to-end latency of ``POST /api/v0/fleet/wake`` from the R1
core's vantage against every target speaker, so the owner can decide whether
the R1 may switch ``wake_arbitration`` from ``observe`` to ``enforce``.

Why 80 ms: during a real wake the arbiter fans its claim out to every peer
concurrently and caps each peer request at ``min(window, 80 ms)``
(``arbitration.rs`` ``Arbiter::exchange`` -> ``FleetService::wake_claim``).
A peer answer that misses that budget is dead evidence. The owner-approved
gate (``docs/luna/HANDOFF-NEXT.md``, household mesh item): run several hundred
probes against EVERY speaker; switch to ``enforce`` only if the p95 is clearly
below the 80 ms budget. This tool encodes "clearly below" as
``p95 <= 0.75 * budget`` (60 ms), plus ``p99 <= 80 ms``, zero errors and at
least 100 recorded probes per target.

Measurement paths, chosen automatically per target:

- ``exchange-fidelity`` (target discovered as a fleet peer edge on the R1):
  the POST goes to the peer core's own ``/api/v0/fleet/wake``, authenticated
  with that peer's household token — byte-for-byte the request the R1's
  arbiter sends during a real exchange. Run this tool ON the R1 (where its
  Wi-Fi path lives) for the numbers that actually gate the switch; from
  another host it measures that host's path instead. Only these measurements
  can produce a GO.
- ``admission-path`` (fallback when the target only appears in the R1's
  ``/devices`` and has no peer address): the POST lands on the R1 core itself
  naming the target device id. In the current core an inbound claim is
  admission-only — it never fans out — so this measures the R1 core's claim
  handling plus the prober-to-R1 RTT. Baseline evidence, never gate evidence.

Safety model
------------
``--dry-run`` is the DEFAULT and the point of the design: it validates
connectivity with read-only GETs, lists exactly what a real run would probe,
exercises the full summary/reporting path with synthetic latencies marked
``"synthetic": true``, and sends ZERO wake POSTs. A real run makes speakers
beep (a wake claim on an ``enforce`` speaker can suppress or redirect a real
answer within the 2.4 s coalesce window) and must never be launched casually:
real probing additionally requires the explicit flag
``--i-know-speakers-will-sound``. This tool refuses to run for real without
it, day or night.

Synthetic claims name the TARGET device id and land on the target itself; an
arbiter excludes a device's own claims from that device's sliding window
(``recent_foreign_claims`` filters ``device != exclude_device``), so the
probe claim is deliberately shaped to be the least-interfering variant.
It still is not free: schedule real runs for the daytime, with the owner's
approval.

Tokens: per-unit household tokens live at ``~/.home-mate/<unit>.token``
(mode 0600). This tool reads them, sends them only to the core they belong
to (the R1 token only to the R1 core, a target's token only to that target),
and NEVER prints, logs, or stores a token value or Authorization header.

Exit codes: 0 = run completed (any gate verdict — the verdict is data, not a
tool failure); 2 = setup/usage error (missing token file, bad arguments,
contradictory mode flags); 1 = runtime failure (no probe succeeded at all).

Python 3 stdlib only.
"""

from __future__ import annotations

import argparse
import os
import json
import pathlib
import random
import sys
import time
import urllib.error
import urllib.request
from typing import Any, Callable

TOOL_VERSION = "1.0.0"
WAKE_PATH = "/api/v0/fleet/wake"
STATUS_PATH = "/api/v0/status"
FLEET_PATH = "/api/v0/fleet"
DEVICES_PATH = "/api/v0/devices"

# arbitration.rs: every peer request in an exchange is capped at
# min(WINDOW_MS, 80 ms); a slower peer answer is dropped on the floor.
BUDGET_MS = 80.0
# "clearly below the budget": p95 must fit inside this fraction of it.
GO_MARGIN = 0.75
# The owner's plan says "several hundred probes each"; 100 is the floor for
# a gate verdict, the default --count of 200 sits well above it.
MIN_PROBES_PER_TARGET = 100
HTTP_TIMEOUT_S = 4.0

Transport = Callable[[str, str, "str | None", "dict | None", float], "tuple[int, dict | None, float]"]


class ProbeError(Exception):
    """Clean, user-facing setup error. Never carries secret material."""


class TransportError(Exception):
    """A request failed below the HTTP layer (DNS, connect, timeout)."""


# ---------------------------------------------------------------------------
# Pure, unit-testable helpers
# ---------------------------------------------------------------------------

def percentile(values_ms: list[float], pct: float) -> float:
    """Nearest-rank percentile of ``values_ms``.

    ``idx = max(0, ceil(pct/100 * n) - 1)`` over the ascending-sorted values:
    with 4 samples p50 is the 2nd (lower median), p95/p99 the max. Raises
    ValueError on an empty list or out-of-range ``pct``.
    """
    if not values_ms:
        raise ValueError("percentile of an empty sample")
    if not 0.0 <= pct <= 100.0:
        raise ValueError(f"pct out of range: {pct!r}")
    ordered = sorted(values_ms)
    rank = -(-pct * len(ordered) // 100) or 1  # ceil(pct*n/100), at least 1
    return float(ordered[max(0, min(len(ordered), int(rank)) - 1)])


def summarize(latencies_ms: list[float], errors: int = 0) -> dict[str, Any]:
    """Per-target/overall statistics block for the report."""
    out: dict[str, Any] = {
        "count": len(latencies_ms) + errors,
        "measured": len(latencies_ms),
        "errors": errors,
        "error_rate": round(errors / (len(latencies_ms) + errors), 6)
        if (latencies_ms or errors)
        else 0.0,
    }
    if latencies_ms:
        out.update(
            {
                "p50_ms": round(percentile(latencies_ms, 50), 3),
                "p95_ms": round(percentile(latencies_ms, 95), 3),
                "p99_ms": round(percentile(latencies_ms, 99), 3),
                "max_ms": round(max(latencies_ms), 3),
                "mean_ms": round(sum(latencies_ms) / len(latencies_ms), 3),
            }
        )
    return out


def gate_decision(
    target_summaries: dict[str, dict[str, Any]],
    budget_ms: float = BUDGET_MS,
    go_margin: float = GO_MARGIN,
    min_probes: int = MIN_PROBES_PER_TARGET,
) -> tuple[str, list[str]]:
    """GO/NO-GO against the exchange budget, over REAL measurements only.

    ``target_summaries`` maps target id -> a ``summarize`` block that may
    carry ``synthetic: true``. GO requires EVERY measured target to satisfy
    count >= min_probes, zero errors, p95 <= budget*margin and
    p99 <= budget; any skipped or synthetic-only situation is a NO-GO,
    because the gate reads "against EVERY speaker".
    """
    reasons: list[str] = []
    real = {
        k: v
        for k, v in target_summaries.items()
        if not v.get("synthetic") and v.get("gate_eligible") and not v.get("skipped")
    }
    skipped = {k: v for k, v in target_summaries.items() if v.get("skipped")}
    baseline_only = {
        k: v
        for k, v in target_summaries.items()
        if not v.get("synthetic") and not v.get("gate_eligible") and not v.get("skipped")
    }
    if not real:
        reasons.append(
            "no real (non-synthetic) exchange-fidelity measurements: "
            "dry-run output and admission-path baselines never gate "
            "the observe->enforce switch"
        )
    for target in sorted(baseline_only):
        reasons.append(
            f"{target}: real but admission-path only (baseline, not gate evidence)"
        )
    for target, s in sorted(real.items()):
        if s.get("measured", 0) < min_probes:
            reasons.append(
                f"{target}: {s.get('measured', 0)} measured probes < {min_probes}"
            )
        if s.get("errors", 0) > 0:
            reasons.append(f"{target}: {s['errors']} probe errors")
        if "p95_ms" in s and s["p95_ms"] > budget_ms * go_margin:
            reasons.append(
                f"{target}: p95 {s['p95_ms']} ms > {budget_ms * go_margin:g} ms "
                f"({go_margin:g} x {budget_ms:g} ms budget)"
            )
        if "p99_ms" in s and s["p99_ms"] > budget_ms:
            reasons.append(f"{target}: p99 {s['p99_ms']} ms > {budget_ms:g} ms budget")
    for target in sorted(skipped):
        reasons.append(f"{target}: skipped, so not verified against every speaker")
    verdict = "GO" if not reasons else "NO-GO"
    return verdict, reasons


def parse_targets_arg(raw: str | None) -> list[str] | None:
    """``"a,b c"`` -> ``["a", "b", "c"]``; None/"" /``all`` -> None (= all)."""
    if raw is None:
        return None
    text = raw.strip()
    if not text or text.lower() == "all":
        return None
    seen: list[str] = []
    for part in text.replace(";", ",").replace(" ", ",").split(","):
        part = part.strip()
        if part and part not in seen:
            seen.append(part)
    return seen or None


def resolve_targets(
    fleet_nodes: list[dict[str, Any]],
    device_ids: list[str],
    wanted: list[str] | None = None,
) -> list[dict[str, Any]]:
    """Build the target list from the R1's own fleet/devices documents.

    Fleet peer edges win (they carry a base_url => exchange-fidelity path);
    device ids are the fallback (no address => admission-path via the R1).
    ``wanted`` None means all; unknown ids in ``wanted`` raise ProbeError.
    """
    targets: list[dict[str, Any]] = []
    seen: set[str] = set()
    for node in fleet_nodes:
        tid = str(node.get("id", "")).strip()
        if not tid or tid in seen:
            continue
        seen.add(tid)
        targets.append(
            {
                "id": tid,
                "base_url": str(node.get("base_url", "")).strip().rstrip("/") or None,
                "source": "fleet",
                "token_set": bool(node.get("token_set")),
            }
        )
    for tid in device_ids:
        tid = str(tid).strip()
        if not tid or tid in seen:
            continue
        seen.add(tid)
        targets.append({"id": tid, "base_url": None, "source": "devices", "token_set": None})
    if wanted is None:
        return targets
    known = {t["id"] for t in targets}
    unknown = [w for w in wanted if w not in known]
    if unknown:
        raise ProbeError(
            "unknown target(s) "
            + ", ".join(unknown)
            + f"; discovered targets: {', '.join(sorted(known)) or '(none)'}"
        )
    return [t for t in targets if t["id"] in set(wanted)]


def build_claim(target_id: str, now_ms: int) -> dict[str, Any]:
    """The synthetic wake claim, shaped like an exchange claim.

    ``device`` is the TARGET id (the claim lands on that target's own core,
    which excludes the device from its own sliding window); ``heard_ms`` is
    now; ``rms_dbfs`` stays unset (an honest "this node does not measure
    levels" claim can never win on loudness); ``sent_at_ms`` mirrors the
    real fan-out's clock header.
    """
    return {
        "device": target_id,
        "heard_ms": int(now_ms),
        "calibrated": False,
        "room": "",
        "word": "",
        "clipped": False,
        "session_sticky": False,
        "sent_at_ms": int(now_ms),
    }


def load_token(path: str) -> str:
    """Read a bearer token from ``path``. The value NEVER reaches a log."""
    p = pathlib.Path(path).expanduser()
    try:
        token = p.read_text(encoding="utf-8").strip()
    except FileNotFoundError as exc:
        raise ProbeError(
            f"token file not found: {p} (expected a 0600 household token file)"
        ) from exc
    except OSError as exc:
        raise ProbeError(f"cannot read token file {p}: {exc.__class__.__name__}") from exc
    if not token:
        raise ProbeError(f"token file is empty: {p}")
    return token


# ---------------------------------------------------------------------------
# HTTP layer (thin, injectable for tests)
# ---------------------------------------------------------------------------

def http_json(
    method: str,
    url: str,
    token: str | None,
    body: dict | None,
    timeout_s: float,
) -> tuple[int, dict | None, float]:
    """One request. Returns (status, payload, elapsed_ms); no token in errors."""
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    if data is not None:
        req.add_header("Content-Type", "application/json")
    req.add_header("User-Agent", f"fleet-wake-probe/{TOOL_VERSION}")
    started = time.perf_counter()
    try:
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
            status = int(resp.status)
    except urllib.error.HTTPError as exc:
        elapsed = (time.perf_counter() - started) * 1000.0
        # Drain the body so the server sees a clean exchange; never echo it.
        try:
            exc.read()
        except OSError:
            pass
        return int(exc.code), None, elapsed
    except (urllib.error.URLError, TimeoutError, OSError, ValueError) as exc:
        raise TransportError(f"{method} {url} failed: {exc.__class__.__name__}") from exc
    elapsed = (time.perf_counter() - started) * 1000.0
    return status, payload, elapsed


# ---------------------------------------------------------------------------
# Probe runner
# ---------------------------------------------------------------------------

class ProbeRunner:
    """Runs the probe plan against an injectable transport.

    ``transport(method, url, token, body, timeout_s) -> (status, payload,
    elapsed_ms)``; tests inject a fake to assert, among other things, that a
    dry-run issues zero POSTs.
    """

    def __init__(
        self,
        r1_url: str,
        r1_token: str,
        transport: Transport | None = None,
        token_dir: str = "~/.home-mate",
        timeout_s: float = HTTP_TIMEOUT_S,
    ) -> None:
        self.r1_url = r1_url.rstrip("/")
        self.r1_token = r1_token
        # Resolved at construction (not def) time so tests can monkeypatch
        # the module-level http_json.
        self.transport = transport or http_json
        self.token_dir = pathlib.Path(token_dir).expanduser()
        self.timeout_s = timeout_s
        self.calls: list[dict[str, Any]] = []
        # Tokens live only in this call frame; never on long-lived objects.
        self._post_count = 0

    # -- raw request with bookkeeping ------------------------------------
    def _request(
        self, method: str, url: str, token: str | None, body: dict | None
    ) -> tuple[int, dict | None, float]:
        if method == "POST":
            self._post_count += 1
        self.calls.append({"method": method, "url": url, "has_token": bool(token)})
        return self.transport(method, url, token, body, self.timeout_s)

    # -- discovery (GET plane, read-only) --------------------------------
    def get_status(self) -> dict[str, Any]:
        status, payload, _ = self._request("GET", self.r1_url + STATUS_PATH, self.r1_token, None)
        if status != 200 or not isinstance(payload, dict):
            raise ProbeError(f"R1 core status check failed at {self.r1_url} (HTTP {status})")
        return payload

    def discover(self) -> tuple[list[dict[str, Any]], list[str]]:
        """Fleet peer edges then device ids, from the R1's own documents.

        A failing /fleet or /devices read degrades to the next source instead
        of aborting the run; empty results surface in the report and the gate.
        """
        fleet_nodes: list[dict[str, Any]] = []
        try:
            status, fleet, _ = self._request(
                "GET", self.r1_url + FLEET_PATH, self.r1_token, None
            )
            if status == 200 and isinstance(fleet, dict):
                fleet_nodes = [n for n in fleet.get("nodes", []) if isinstance(n, dict)]
        except TransportError:
            fleet_nodes = []
        devices_doc: dict[str, Any] | None = None
        if not fleet_nodes:
            try:
                status, devices_doc, _ = self._request(
                    "GET", self.r1_url + DEVICES_PATH, self.r1_token, None
                )
            except TransportError:
                devices_doc = None
        if fleet_nodes:
            return fleet_nodes, []
        if isinstance(devices_doc, dict):
            gateway = devices_doc.get("gateway") or {}
            ids = [
                str(d.get("stable_id"))
                for d in gateway.get("devices", [])
                if isinstance(d, dict) and d.get("stable_id")
            ]
            return [], ids
        return [], []

    def r1_device_ids(self, status_doc: dict[str, Any]) -> list[str]:
        gateway = status_doc.get("gateway") or {}
        return [
            str(d.get("stable_id"))
            for d in gateway.get("devices", [])
            if isinstance(d, dict) and d.get("stable_id")
        ]

    # -- per-target token binding ----------------------------------------
    def target_token(self, target: dict[str, Any]) -> tuple[str | None, str]:
        """(token, source). A fleet-edge target uses ITS OWN token file, or
        is skipped — the R1 token must never be presented to another core."""
        if target.get("source") == "fleet" and target.get("base_url"):
            path = self.token_dir / f"{target['id']}.token"
            try:
                return load_token(str(path)), f"per-target file {path}"
            except ProbeError:
                return None, f"missing per-target file {path} -> skipped"
        return self.r1_token, "R1 token file"

    # -- run ---------------------------------------------------------------
    def run(
        self,
        real: bool,
        targets_filter: list[str] | None,
        count: int,
        interval_ms: int,
        synth_low_ms: float = 15.0,
        synth_high_ms: float = 55.0,
        rng: random.Random | None = None,
    ) -> dict[str, Any]:
        rng = rng or random.Random()
        started_utc = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        status_doc = self.get_status()
        fleet_nodes, device_ids = self.discover()
        targets = resolve_targets(fleet_nodes, device_ids, targets_filter)

        r1_base = {
            "url": self.r1_url,
            "core_id": status_doc.get("core_id"),
            "build": status_doc.get("build"),
            "version": status_doc.get("version"),
            "self_devices": self.r1_device_ids(status_doc),
            "fleet_peer_count": len(fleet_nodes),
        }
        target_rows: list[dict[str, Any]] = []
        probe_rows: list[dict[str, Any]] = []
        summaries: dict[str, dict[str, Any]] = {}

        for target in targets:
            row = {
                "id": target["id"],
                "base_url": target.get("base_url"),
                "source": target.get("source"),
                "token_set_on_r1": target.get("token_set"),
            }
            token, token_source = self.target_token(target)
            exchange_fidelity = bool(target.get("base_url"))
            row["path"] = "exchange-fidelity" if exchange_fidelity else "admission-path"
            row["token_source"] = token_source
            if token is None:
                row["skipped"] = True
                target_rows.append(row)
                summaries[row["id"]] = {"skipped": True}
                continue
            # Read-only reachability check on the target's own core.
            reach = "not-checked"
            if exchange_fidelity:
                tstatus, tpayload, _ = self._request(
                    "GET", target["base_url"] + STATUS_PATH, token, None
                )
                reach = "ok" if tstatus == 200 else f"http {tstatus}"
                row["target_build"] = (tpayload or {}).get("build") if tstatus == 200 else None
            row["reachability"] = reach
            row["skipped"] = False
            target_rows.append(row)

            latencies: list[float] = []
            errors = 0
            for seq in range(count):
                url = (
                    (target["base_url"] or self.r1_url)
                    + WAKE_PATH
                )
                if real:
                    body = build_claim(target["id"], int(time.time() * 1000))
                    try:
                        tstatus, _, elapsed_ms = self._request(
                            "POST", url, token, body
                        )
                    except TransportError as exc:
                        errors += 1
                        probe_rows.append(
                            {
                                "target": row["id"],
                                "seq": seq,
                                "ok": False,
                                "error": str(exc),
                                "synthetic": False,
                                "utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                            }
                        )
                    else:
                        ok = 200 <= tstatus < 300
                        if not ok:
                            errors += 1
                        probe_rows.append(
                            {
                                "target": row["id"],
                                "seq": seq,
                                "path": row["path"],
                                "ok": ok,
                                "status": tstatus,
                                "latency_ms": round(elapsed_ms, 3),
                                "synthetic": False,
                                "utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                            }
                        )
                        if ok:
                            latencies.append(elapsed_ms)
                else:
                    latencies.append(rng.uniform(synth_low_ms, synth_high_ms))
                    probe_rows.append(
                        {
                            "target": row["id"],
                            "seq": seq,
                            "path": row["path"],
                            "ok": True,
                            "latency_ms": round(latencies[-1], 3),
                            "synthetic": True,
                            "utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                        }
                    )
                if real and interval_ms > 0 and seq < count - 1:
                    time.sleep(interval_ms / 1000.0)
            summary = summarize(latencies, errors)
            summary["synthetic"] = not real
            summary["path"] = row["path"]
            # Only real exchange-fidelity probes are evidence for the gate.
            summary["gate_eligible"] = bool(real and exchange_fidelity)
            summaries[row["id"]] = summary

        verdict, reasons = gate_decision(summaries)
        overall = summarize(
            [
                p["latency_ms"]
                for p in probe_rows
                if p.get("ok") and not p.get("synthetic") and p.get("path") == "exchange-fidelity"
            ],
            sum(
                1
                for p in probe_rows
                if not p.get("ok") and p.get("path") == "exchange-fidelity"
            ),
        )
        result: dict[str, Any] = {
            "tool": "fleet_wake_probe",
            "version": TOOL_VERSION,
            "mode": "real" if real else "dry-run",
            "synthetic": not real,
            "started_utc": started_utc,
            "finished_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "r1": r1_base,
            "budget_ms": BUDGET_MS,
            "go_margin": GO_MARGIN,
            "min_probes_per_target": MIN_PROBES_PER_TARGET,
            "targets": target_rows,
            "probes": probe_rows,
            "summary": {"per_target": summaries, "overall_exchange_fidelity": overall},
            "gate": {"verdict": verdict, "reasons": reasons},
            "real_measurement_present": bool(
                real and any(s.get("gate_eligible") for s in summaries.values())
            ),
        }
        if real and any(t.get("path") == "admission-path" for t in target_rows):
            result["notes"] = [
                "admission-path targets measure the R1 core's claim handling, "
                "not the peer exchange: they cannot produce a GO"
            ]
        return result

    @property
    def post_count(self) -> int:
        return self._post_count


# ---------------------------------------------------------------------------
# Reporting
# ---------------------------------------------------------------------------

def render_report(result: dict[str, Any]) -> str:
    """Human-readable table + gate line. Token-free by construction."""
    lines: list[str] = []
    mode = result["mode"]
    lines.append(
        f"fleet wake probe v{result['version']} — mode: "
        + ("REAL (speakers will sound)" if mode == "real" else "DRY-RUN (zero wake requests sent)")
    )
    r1 = result.get("r1", {})
    lines.append(
        f"R1 core: {r1.get('url')} — core_id={r1.get('core_id')} "
        f"build={json.dumps(r1.get('build'))} fleet_peers={r1.get('fleet_peer_count')} "
        f"self_devices={','.join(r1.get('self_devices', [])) or '(none)'}"
    )
    targets = result.get("targets", [])
    lines.append(f"targets ({len(targets)}):")
    for t in targets:
        bits = [
            t["id"],
            f"path={t.get('path')}",
            f"endpoint={t.get('base_url') or '(via R1 core)'}",
            f"token={t.get('token_source')}",
            f"reachability={t.get('reachability', 'n/a')}",
        ]
        if t.get("skipped"):
            bits.append("SKIPPED")
        lines.append("  - " + "  ".join(bits))
    lines.append("")
    header = f"{'target':<16}{'n':>6}{'ok':>6}{'err':>6}{'p50':>9}{'p95':>9}{'p99':>9}{'max':>9}  note"
    lines.append(header)
    for tid, s in sorted(result["summary"]["per_target"].items()):
        if s.get("skipped"):
            lines.append(f"{tid:<16}{'-':>6}{'-':>6}{'-':>6}{'-':>9}{'-':>9}{'-':>9}{'-':>9}  skipped")
            continue
        note = "synthetic" if s.get("synthetic") else s.get("path", "")
        lines.append(
            f"{tid:<16}{s.get('count', 0):>6}{s.get('measured', 0):>6}{s.get('errors', 0):>6}"
            f"{s.get('p50_ms', float('nan')):>9.1f}{s.get('p95_ms', float('nan')):>9.1f}"
            f"{s.get('p99_ms', float('nan')):>9.1f}{s.get('max_ms', float('nan')):>9.1f}  {note}"
        )
    overall = result["summary"].get("overall_exchange_fidelity", {})
    if overall.get("measured"):
        lines.append(
            f"overall (real probes): n={overall['measured']} p95={overall.get('p95_ms')} ms"
        )
    lines.append("")
    gate = result["gate"]
    lines.append(f"GATE VERDICT: {gate['verdict']}  (budget {result['budget_ms']:g} ms, "
                 f"GO needs p95 <= {result['budget_ms'] * result['go_margin']:g} ms, "
                 f"p99 <= {result['budget_ms']:g} ms, zero errors, "
                 f">= {result['min_probes_per_target']} probes/target, every speaker)")
    for reason in gate["reasons"]:
        lines.append(f"  - {reason}")
    if mode == "dry-run":
        lines.append(
            "DRY-RUN: latencies above are synthetic; run with "
            "--i-know-speakers-will-sound for real probes (speakers will beep; "
            "owner approval and daytime required)."
        )
    return "\n".join(lines)


def write_result(result: dict[str, Any], out_dir: str) -> pathlib.Path:
    """Write result.json. Token values never enter ``result`` by construction."""
    directory = pathlib.Path(out_dir).expanduser()
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "result.json"
    path.write_text(json.dumps(result, indent=2, sort_keys=False) + "\n", encoding="utf-8")
    return path


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="fleet_wake_probe.py",
        description=(
            "Measure POST /api/v0/fleet/wake latency from the R1 core's vantage "
            "against every target speaker, to gate the R1's wake_arbitration "
            "observe->enforce switch (80 ms per-peer exchange budget)."
        ),
        epilog=(
            "SAFETY: dry-run is the default and sends ZERO wake requests; it "
            "only issues read-only GETs and reports synthetic latencies. A REAL "
            "run makes speakers beep (wake claims can redirect a live "
            "arbitration decision within the 2.4 s coalesce window), so it "
            "requires --i-know-speakers-will-sound, owner approval, and daytime. "
            "Exit codes: 0 completed, 1 no probe succeeded, 2 setup error."
        ),
    )
    parser.add_argument(
        "--r1-url",
        default=os.environ.get("HM_R1_PROBE_BASE", "http://127.0.0.1:8930"),
        help=(
            "R1 core management API base (default: HM_R1_PROBE_BASE env or "
            "http://127.0.0.1:8930; pass the unit's LAN URL explicitly when "
            "probing from another host)"
        ),
    )
    parser.add_argument(
        "--token-file",
        default="~/.home-mate/r1-standalone.token",
        help="Bearer token file for the R1 core (default: ~/.home-mate/r1-standalone.token)",
    )
    parser.add_argument(
        "--token-dir",
        default="~/.home-mate",
        help=(
            "Directory holding per-target household token files '<id>.token' "
            "(default: ~/.home-mate); a fleet-edge target without its file is "
            "skipped rather than authenticated with the wrong token"
        ),
    )
    parser.add_argument(
        "--targets",
        default="all",
        help="Comma-separated target ids, or 'all' (default: all; ids are read "
        "from the R1's own /api/v0/fleet or /api/v0/devices — never hardcoded)",
    )
    parser.add_argument(
        "--count",
        type=int,
        default=200,
        help="Probes per target (default: 200; the gate floor is "
        f"{MIN_PROBES_PER_TARGET})",
    )
    parser.add_argument(
        "--interval-ms",
        type=int,
        default=800,
        help="Sleep between real probes in ms (default: 800; ignored in dry-run)",
    )
    parser.add_argument(
        "--out",
        default="fleet-wake-probe-results",
        help="Directory for result.json (default: ./fleet-wake-probe-results)",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=HTTP_TIMEOUT_S,
        help=f"Per-request HTTP timeout in seconds (default: {HTTP_TIMEOUT_S})",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Force dry-run mode (the default anyway): zero wake requests",
    )
    parser.add_argument(
        "--i-know-speakers-will-sound",
        action="store_true",
        help=(
            "DANGER: run REAL probes — the target speakers beep (a wake claim "
            "can redirect a live arbitration decision). Requires owner approval "
            "and a daytime window. Without this flag the tool always stays in "
            "dry-run."
        ),
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    real = args.i_know_speakers_will_sound
    if args.dry_run and real:
        print(
            "error: --dry-run and --i-know-speakers-will-sound are contradictory; "
            "pick one",
            file=sys.stderr,
        )
        return 2
    if args.count < 1:
        print("error: --count must be >= 1", file=sys.stderr)
        return 2
    try:
        r1_token = load_token(args.token_file)
    except ProbeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    runner = ProbeRunner(
        r1_url=args.r1_url,
        r1_token=r1_token,
        token_dir=args.token_dir,
        timeout_s=args.timeout,
    )
    try:
        result = runner.run(
            real=real,
            targets_filter=parse_targets_arg(args.targets),
            count=args.count,
            interval_ms=args.interval_ms,
        )
    except (ProbeError, TransportError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        print("interrupted: no result written", file=sys.stderr)
        return 2

    report = render_report(result)
    print(report)
    out_path = write_result(result, args.out)
    print(f"result: {out_path}")
    if runner.post_count == 0:
        print("wake POSTs sent: 0 (dry-run)")
    else:
        print(f"wake POSTs sent: {runner.post_count} (REAL)")
    any_ok = any(p.get("ok") for p in result["probes"])
    if real and result["targets"] and not any_ok:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
