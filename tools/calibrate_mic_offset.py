#!/usr/bin/env python3
"""Compute per-unit `mic_gain_offset_db` from recent `/api/v0/voice/events`.

Reads raw pre-offset `rms_dbfs` samples (`keyword_source`, or `wake_claim.raw_rms_dbfs`,
or legacy `wake_claim` / `arbitration_*` minus the unit's current `mic_gain_offset_db`)
from each reachable unit, computes per-unit median raw dBFS, and suggests
`mic_gain_offset_db = baseline_median - unit_median` relative to a chosen baseline unit.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import statistics
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any

MAX_REASONABLE_OFFSET_DB = 6.0
MAX_REASONABLE_IQR_DB = 6.0


def parse_unit_spec(
    spec: str, default_port: int, default_token: str | None
) -> tuple[str, str, str | None]:
    """Parse `id=host[:port][@token]` into `(unit_id, base_url, token)`."""
    if "=" not in spec:
        raise ValueError(f"invalid --unit {spec!r}: expected id=host[:port][@token]")
    unit_id, rest = spec.split("=", 1)
    token = default_token
    if "@" in rest:
        rest, token = rest.rsplit("@", 1)
    if rest.startswith("http://") or rest.startswith("https://"):
        base_url = rest.rstrip("/")
    elif ":" in rest:
        base_url = f"http://{rest}"
    else:
        base_url = f"http://{rest}:{default_port}"
    return unit_id.strip(), base_url, token


def fetch_json(url: str, token: str | None, timeout: float) -> Any:
    req = urllib.request.Request(url)
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8"))


def fetch_events(
    base_url: str,
    token: str | None,
    limit: int,
    timeout: float,
    since_ms: int | None = None,
) -> list[dict[str, Any]]:
    url = f"{base_url}/api/v0/voice/events?limit={limit}&tail=true"
    if since_ms is not None and since_ms > 0:
        url += f"&since={since_ms}"
    payload = fetch_json(url, token, timeout)
    events = payload.get("events", []) if isinstance(payload, dict) else []
    return events if isinstance(events, list) else []


def fetch_current_offset_db(
    base_url: str, unit_id: str, token: str | None, timeout: float
) -> float:
    """Read the unit's currently configured `mic_gain_offset_db` (0.0 if unavailable)."""
    try:
        encoded_id = urllib.parse.quote(unit_id, safe="")
        payload = fetch_json(
            f"{base_url}/api/v0/devices/{encoded_id}/profile", token, timeout
        )
    except (urllib.error.URLError, TimeoutError, ValueError):
        return 0.0
    if not isinstance(payload, dict):
        return 0.0
    uap = payload.get("unit_acoustic_profile")
    if isinstance(uap, dict) and isinstance(uap.get("mic_gain_offset_db"), (int, float)):
        return float(uap["mic_gain_offset_db"])
    if isinstance(payload.get("mic_gain_offset_db"), (int, float)):
        return float(payload["mic_gain_offset_db"])
    return 0.0


def _valid_db(val: Any) -> float | None:
    if isinstance(val, bool) or not isinstance(val, (int, float)):
        return None
    f = float(val)
    if -120.0 <= f <= 30.0:
        return f
    return None


def extract_rms_samples(
    events: list[dict[str, Any]],
    unit_id: str,
    *,
    since_ms: int | None = None,
    current_offset_db: float = 0.0,
) -> list[float]:
    """Extract raw pre-offset `rms_dbfs` samples for `unit_id`.

    Priority:
    1. `keyword_source` events for `unit_id` (always raw gateway pre-offset `rms_dbfs`).
    2. `wake_claim` events with explicit `raw_rms_dbfs` (or `rms_dbfs - mic_gain_offset_db`).
    3. Fallback to legacy `wake_claim` / `arbitration_*` top-level `claims` (or
       legacy `decision.claims`), subtracting `current_offset_db` so existing
       offsets are never double-counted.
    """
    filtered: list[dict[str, Any]] = []
    for ev in events:
        if not isinstance(ev, dict):
            continue
        if since_ms is not None:
            ts = ev.get("ts_ms")
            if isinstance(ts, (int, float)) and int(ts) < since_ms:
                continue
        filtered.append(ev)

    raw_keyword_samples: list[float] = []
    for ev in filtered:
        if str(ev.get("kind", "")) != "keyword_source":
            continue
        if ev.get("device") != unit_id:
            continue
        db = _valid_db(ev.get("rms_dbfs"))
        if db is not None:
            raw_keyword_samples.append(db)
    if raw_keyword_samples:
        return raw_keyword_samples

    fallback_samples: list[float] = []
    for ev in filtered:
        kind = str(ev.get("kind", ""))
        if kind != "wake_claim" and not kind.startswith("arbitration_"):
            continue
        ev_dev = ev.get("device")
        if kind == "wake_claim" and (ev_dev is None or ev_dev == unit_id):
            raw_db = _valid_db(ev.get("raw_rms_dbfs"))
            if raw_db is not None:
                fallback_samples.append(raw_db)
                continue
            post_db = _valid_db(ev.get("rms_dbfs"))
            if post_db is not None:
                off = ev.get("mic_gain_offset_db")
                eff_off = float(off) if isinstance(off, (int, float)) and not isinstance(off, bool) else current_offset_db
                fallback_samples.append(post_db - eff_off)
                continue
        # Direct `rms_dbfs` on arbitration_* event.
        if (ev_dev is None or ev_dev == unit_id) and _valid_db(ev.get("rms_dbfs")) is not None:
            fallback_samples.append(float(ev["rms_dbfs"]) - current_offset_db)
            continue
        # Nested `claim.rms_dbfs` if present.
        claim = ev.get("claim")
        if isinstance(claim, dict) and claim.get("device") == unit_id:
            db = _valid_db(claim.get("rms_dbfs"))
            if db is not None:
                fallback_samples.append(db - current_offset_db)
                continue
        # Top-level `claims` list (actual Core wire schema) or legacy `decision.claims`.
        claims_list = ev.get("claims")
        if not isinstance(claims_list, list):
            dec = ev.get("decision")
            claims_list = dec.get("claims") if isinstance(dec, dict) else None
        if isinstance(claims_list, list):
            for c in claims_list:
                if (
                    isinstance(c, dict)
                    and c.get("device") == unit_id
                    and str(c.get("word", "")).strip() != ""
                ):
                    db = _valid_db(c.get("rms_dbfs"))
                    if db is not None:
                        fallback_samples.append(db - current_offset_db)
    return fallback_samples


def sample_iqr(samples: list[float]) -> float:
    if len(samples) < 4:
        return 0.0
    qs = statistics.quantiles(samples, n=4)
    return qs[2] - qs[0]


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="Compute per-unit mic_gain_offset_db from raw voice events."
    )
    ap.add_argument(
        "--unit",
        action="append",
        required=True,
        help="Unit spec: id=host[:port][@token] (repeatable)",
    )
    ap.add_argument("--baseline", required=True, help="Baseline unit id (offset 0.0 dB)")
    ap.add_argument(
        "--port", type=int, default=8930, help="Default core HTTP port (default: 8930)"
    )
    ap.add_argument("--token", default=None, help="Default bearer token")
    ap.add_argument(
        "--token-file",
        default=None,
        help="Path to file containing default bearer token (overrides --token if unset)",
    )
    ap.add_argument(
        "--since-minutes",
        type=float,
        default=None,
        help="Only include events from the last N minutes (recommended during a 50 cm calibration run)",
    )
    ap.add_argument(
        "--since-ms",
        type=int,
        default=None,
        help="Only include events with ts_ms >= SINCE_MS (epoch ms)",
    )
    ap.add_argument(
        "--min-samples",
        type=int,
        default=3,
        help="Warn when a unit has fewer than N samples (default: 3)",
    )
    ap.add_argument(
        "--limit",
        type=int,
        default=500,
        help="Max events to fetch per unit (default: 500)",
    )
    ap.add_argument(
        "--timeout",
        type=float,
        default=4.0,
        help="HTTP timeout in seconds (default: 4.0)",
    )
    args = ap.parse_args(argv)

    default_token = args.token
    if not default_token and args.token_file:
        default_token = pathlib.Path(args.token_file).expanduser().read_text(encoding="utf-8").strip()

    since_ms = args.since_ms
    if since_ms is None and args.since_minutes is not None:
        since_ms = int((time.time() - args.since_minutes * 60.0) * 1000)

    medians: dict[str, float] = {}
    counts: dict[str, int] = {}
    iqrs: dict[str, float] = {}
    errors: dict[str, str] = {}

    for spec in args.unit:
        unit_id, base_url, token = parse_unit_spec(spec, args.port, default_token)
        try:
            events = fetch_events(base_url, token, args.limit, args.timeout, since_ms=since_ms)
            cur_off = fetch_current_offset_db(base_url, unit_id, token, args.timeout)
        except (urllib.error.URLError, TimeoutError, ValueError) as exc:
            errors[unit_id] = str(exc)
            continue
        samples = extract_rms_samples(
            events, unit_id, since_ms=since_ms, current_offset_db=cur_off
        )
        counts[unit_id] = len(samples)
        if samples:
            medians[unit_id] = statistics.median(samples)
            iqrs[unit_id] = sample_iqr(samples)

    if args.baseline not in medians:
        print(
            f"error: baseline unit {args.baseline!r} has no raw rms_dbfs samples "
            f"(errors={errors})",
            file=sys.stderr,
        )
        return 1

    baseline_db = medians[args.baseline]
    print(f"Baseline: {args.baseline} = {baseline_db:.2f} raw dBFS (n={counts[args.baseline]})")
    print(f"{'Unit':<12} {'Samples':>7} {'Raw Median':>12} {'IQR':>6} {'Offset dB':>10}  Payload")
    print("-" * 88)
    for spec in args.unit:
        unit_id, _, _ = parse_unit_spec(spec, args.port, default_token)
        if unit_id in errors:
            print(f"{unit_id:<12} {'ERR':>7} {'-':>12} {'-':>6} {'-':>10}  {errors[unit_id]}")
            continue
        n = counts.get(unit_id, 0)
        if unit_id not in medians:
            print(f"{unit_id:<12} {n:>7} {'-':>12} {'-':>6} {'-':>10}  no raw rms_dbfs samples")
            continue
        med = medians[unit_id]
        iqr = iqrs.get(unit_id, 0.0)
        offset = round(baseline_db - med, 2)
        payload = json.dumps({"mic_gain_offset_db": offset, "mic_calibrated": True})
        warnings: list[str] = []
        if n < args.min_samples:
            warnings.append(f"LOW_N<{args.min_samples}")
        if iqr > MAX_REASONABLE_IQR_DB:
            warnings.append(f"HIGH_SPREAD_IQR={iqr:.1f}dB")
        if abs(offset) > MAX_REASONABLE_OFFSET_DB:
            warnings.append(f"EXTREME_OFFSET>{MAX_REASONABLE_OFFSET_DB:.0f}dB_CHECK_BLEED")
        warn_suffix = f"  [WARN: {', '.join(warnings)}]" if warnings else ""
        print(f"{unit_id:<12} {n:>7} {med:>12.2f} {iqr:>6.1f} {offset:>+10.2f}  {payload}{warn_suffix}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
