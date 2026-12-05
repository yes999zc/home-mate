#!/usr/bin/env python3
"""Read-only comparison of two Home Mate cores' management config (C4 tool).

Compares, per core:

- ``GET /api/v0/config/services``
- ``GET /api/v0/config/audio``
- ``GET /api/v0/mode``
- ``GET /api/v0/fleet``

The owner-approved use is the pre-release check: boot or reach two cores
(usually the fleet unit that already runs the previous release and the unit
about to be upgraded), diff them, and review every difference that is not a
known per-unit intentional difference.

Secrets are NEVER compared or printed: any key whose name contains
``api_key``, ``token``, ``secret`` or ``password`` (case-insensitive) is
reduced to ``<set>`` / ``<unset>`` before comparison, so only the presence
fact is diffed and only the presence fact can reach the output (human table
and ``--json`` alike). Token files are read once and their contents are never
printed, logged, or embedded in error messages.

Known intentional differences (per AGENTS.md: acoustic parameters are
measured per unit and are not copied across units) are whitelisted by
default:

- ``audio.device_overrides.*.curve``      per-device EQ curve
- ``audio.device_overrides.*.bands``      per-device EQ bands
- ``mode.vad.start_db`` / ``mode.vad.end_db``   per-unit VAD thresholds
- ``mode.kws_threshold`` / ``mode.kws_score``   per-unit wake sensitivity
- ``mode.devices.*.kws_threshold`` / ``mode.devices.*.kws_score``
- ``fleet.nodes.*.token_set``             tokenless-LAN units intentionally
                                          differ in peer token presence

Extend per run with ``--ignore path.sub.path`` (``*`` matches exactly one
segment; a pattern also ignores everything below it). Note that ``/mode``
mixes config with live runtime state (announce queues, playback, journal
stats) and ``/fleet`` names each unit's own peers, so unit-specific runs
typically add ignores such as ``--ignore fleet.self_id``.

Exit codes: 0 = identical (no finding), 1 = differences or endpoint errors
found, 2 = usage error (bad arguments, unreadable token file).

Usage::

    python3 tools/config_diff.py http://192.0.2.10:8930 http://192.0.2.11:8930 \
        ~/.home-mate/dot2-a.token ~/.home-mate/dot2-b.token
    python3 tools/config_diff.py ... --ignore fleet.self_id --json
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.request
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple

ENDPOINTS: Tuple[Tuple[str, str], ...] = (
    ("services", "/api/v0/config/services"),
    ("audio", "/api/v0/config/audio"),
    ("mode", "/api/v0/mode"),
    ("fleet", "/api/v0/fleet"),
)

SECRET_MARKERS = ("api_key", "token", "secret", "password")

# Device-list identity keys, in priority order: when a list of objects is
# flattened, entries are sorted by the first identity key present so that two
# cores reporting the same devices in a different order do not produce
# spurious index diffs ("per-device key normalization").
IDENTITY_KEYS = ("device", "id", "name", "self_id")

# Keys whose LIST of objects is order-normalized by identity regardless of
# the list's path. Kept narrow on purpose: unknown object lists keep their
# order so a real reordering stays visible.
NORMALIZED_LIST_KEYS = ("devices", "nodes")

DEFAULT_IGNORES: Tuple[str, ...] = (
    # Per-device EQ overrides: measured per unit (C2 slice 2 stores one
    # AudioEqConfig {curve, bands} per device id under `device_overrides`;
    # `devices` itself is a plain list of ids). Curves legitimately differ
    # across units, so both keys of the override are whitelisted.
    "audio.device_overrides.*.curve",
    "audio.device_overrides.*.bands",
    # Wake/VAD acoustic tuning: measured per unit, never copied across units.
    "mode.vad.start_db",
    "mode.vad.end_db",
    "mode.kws_threshold",
    "mode.kws_score",
    "mode.devices.*.kws_threshold",
    "mode.devices.*.kws_score",
    # Tokenless-LAN auth shape: whether a peer carries a household token is
    # an intentional per-deployment difference (values are masked anyway).
    "fleet.nodes.*.token_set",
)

EXIT_IDENTICAL = 0
EXIT_DIFFERENCES = 1
EXIT_USAGE = 2


def is_secret_key(key: str) -> bool:
    lowered = key.lower()
    return any(marker in lowered for marker in SECRET_MARKERS)


def mask_secret(key: str, value: Any) -> Any:
    """Reduce a secret-bearing value to its set/unset fact.

    Only the KEY NAME decides this; the value is never inspected beyond
    truthiness, never rendered, and never compared by content.
    """
    if is_secret_key(key):
        return "<set>" if value else "<unset>"
    return value


def identity_of(entry: Any) -> str:
    """Sort identity for one object entry of a normalized device list."""
    if isinstance(entry, dict):
        for key in IDENTITY_KEYS:
            value = entry.get(key)
            if isinstance(value, str) and value:
                return value
        return json.dumps(entry, sort_keys=True, ensure_ascii=False)
    return json.dumps(entry, sort_keys=True, ensure_ascii=False)


def normalize_node(node: Any, key: str) -> Any:
    """Order-normalize a known device list (sort object entries by identity).

    Scalar lists and dicts pass through unchanged; only lists of objects
    under ``devices`` / ``nodes`` keys are reordered.
    """
    if key in NORMALIZED_LIST_KEYS and isinstance(node, list) and node and all(
        isinstance(item, (dict, list)) for item in node
    ):
        return sorted(node, key=identity_of)
    return node


def flatten(prefix: str, node: Any, out: Dict[str, str]) -> None:
    """Flatten a JSON tree into ``path -> rendered leaf`` entries.

    Every leaf passes through :func:`mask_secret` on the way in, so no secret
    value can survive into the map that comparison and rendering read.
    """
    if isinstance(node, dict):
        for key in sorted(node):
            child = node[key]
            if isinstance(child, list) and is_secret_key(key):
                # A LIST under a secret-named key is one set/unset fact:
                # the scalar-list branch below would render the elements
                # verbatim (they carry no keys of their own to mask by),
                # so reduce the whole list before it can reach the map.
                out[f"{prefix}.{key}"] = render(mask_secret(key, child))
            elif isinstance(child, (dict, list)):
                flatten(f"{prefix}.{key}", normalize_node(child, key), out)
            else:
                out[f"{prefix}.{key}"] = render(mask_secret(key, child))
    elif isinstance(node, list):
        for index, item in enumerate(node):
            if isinstance(item, (dict, list)):
                flatten(f"{prefix}.{index}", normalize_node(item, ""), out)
            else:
                # A scalar list stays one leaf so [a, b] vs [b, a] is one
                # visible ordering difference, not index churn.
                out[prefix] = render(node)
                break
        else:
            if not node:
                out[prefix] = "[]"
    else:
        out[prefix] = render(node)


def render(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, sort_keys=True)


def pattern_segments(pattern: str) -> List[str]:
    return pattern.split(".")


def is_ignored(path: str, ignores: Sequence[str]) -> bool:
    """True when an ignore pattern equals or is a parent of ``path``.

    ``*`` matches exactly one segment. ``mode.vad`` therefore also ignores
    ``mode.vad.start_db``.
    """
    segments = path.split(".")
    for pattern in ignores:
        pat = pattern_segments(pattern)
        if len(pat) > len(segments):
            continue
        if all(p == "*" or p == s for p, s in zip(pat, segments[: len(pat)])):
            return True
    return False


def diff_maps(
    left: Dict[str, str],
    right: Dict[str, str],
    ignores: Sequence[str],
    left_label: str,
    right_label: str,
) -> List[Dict[str, str]]:
    """Compare two flattened maps into masked, ignore-filtered findings."""
    findings: List[Dict[str, str]] = []
    for path in sorted(set(left) | set(right)):
        if is_ignored(path, ignores):
            continue
        in_left, in_right = path in left, path in right
        if in_left and in_right:
            if left[path] == right[path]:
                continue
            findings.append(
                {
                    "path": path,
                    "kind": "different",
                    left_label: left[path],
                    right_label: right[path],
                }
            )
        elif in_left:
            findings.append({"path": path, "kind": "only_in_" + left_label, left_label: left[path]})
        else:
            findings.append(
                {"path": path, "kind": "only_in_" + right_label, right_label: right[path]}
            )
    return findings


def fetch_json(url: str, token: str, timeout: float) -> Any:
    """GET one endpoint with bearer auth. Never prints the token."""
    request = urllib.request.Request(url, method="GET")
    request.add_header("Authorization", "Bearer " + token)
    request.add_header("Accept", "application/json")
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read().decode("utf-8"))


def collect_side(
    base: str,
    token: str,
    timeout: float,
    fetch: Callable[[str, str, float], Any],
) -> Dict[str, str]:
    """Fetch all four endpoints from one core into one flattened map."""
    flat: Dict[str, str] = {}
    errors: Dict[str, str] = {}
    for name, path in ENDPOINTS:
        try:
            payload = fetch(base.rstrip("/") + path, token, timeout)
        except Exception as exc:  # noqa: BLE001 - recorded as a finding
            errors[name] = f"{type(exc).__name__}: {exc}"
            continue
        flatten(name, payload, flat)
    # Endpoint errors become findings through a reserved pseudo-path so a
    # missing endpoint on one side can never pass silently.
    for name, message in sorted(errors.items()):
        flat[f"_endpoint.{name}"] = message
    return flat


def build_table(
    findings: List[Dict[str, str]], left_label: str, right_label: str
) -> str:
    if not findings:
        return "IDENTICAL: no reportable difference (default whitelist applied)."
    width = max(len(f["path"]) for f in findings)
    lines = [f"{ 'path'.ljust(width) }  finding"]
    for finding in findings:
        row = finding["path"].ljust(width)
        kind = finding["kind"]
        if kind == "different":
            row += f"  {left_label}={finding[left_label]}  {right_label}={finding[right_label]}"
        elif kind.startswith("only_in_"):
            side = kind[len("only_in_") :]
            row += f"  only in {side}: {finding[side]}"
        else:  # pragma: no cover - kinds are produced by diff_maps only
            row += f"  {kind}"
        lines.append(row)
    return "\n".join(lines)


def read_token(path: str) -> str:
    with open(path, "r", encoding="utf-8") as handle:
        token = handle.read().strip()
    if not token:
        raise ValueError(f"token file is empty: {path}")
    return token


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="config_diff.py",
        description="Read-only diff of two cores' services/audio/mode/fleet config.",
    )
    parser.add_argument("base_a", help="first core base URL, e.g. http://192.0.2.10:8930")
    parser.add_argument("base_b", help="second core base URL")
    parser.add_argument("token_a", help="bearer token file for the first core (never printed)")
    parser.add_argument("token_b", help="bearer token file for the second core (never printed)")
    parser.add_argument(
        "--ignore",
        action="append",
        default=[],
        metavar="PATH",
        help="ignore one path pattern (* = one segment; also ignores below it); repeatable",
    )
    parser.add_argument("--json", action="store_true", help="machine-readable output")
    parser.add_argument("--timeout", type=float, default=10.0, help="per-request timeout seconds")
    return parser.parse_args(argv)


def run(
    argv: Optional[Sequence[str]] = None,
    fetch: Optional[Callable[[str, str, float], Any]] = None,
) -> int:
    """Run the tool. ``fetch`` is injectable for tests. Returns the exit code."""
    args = parse_args(argv)
    if fetch is None:
        fetch = fetch_json
    for scheme in ("http://", "https://"):
        if args.base_a.startswith(scheme) and args.base_b.startswith(scheme):
            break
    else:
        print("usage error: base URLs must start with http:// or https://", file=sys.stderr)
        return EXIT_USAGE
    try:
        token_a = read_token(args.token_a)
        token_b = read_token(args.token_b)
    except (OSError, ValueError) as exc:
        print(f"usage error: {exc}", file=sys.stderr)
        return EXIT_USAGE

    left_label, right_label = "A", "B"
    ignores = list(DEFAULT_IGNORES) + list(args.ignore)
    left = collect_side(args.base_a, token_a, args.timeout, fetch)
    right = collect_side(args.base_b, token_b, args.timeout, fetch)
    findings = diff_maps(left, right, ignores, left_label, right_label)

    if args.json:
        print(
            json.dumps(
                {
                    "a": args.base_a,
                    "b": args.base_b,
                    "identical": not findings,
                    "findings": findings,
                },
                ensure_ascii=False,
                indent=2,
                sort_keys=True,
            )
        )
    else:
        print(build_table(findings, left_label, right_label))
        print(
            f"exit: {EXIT_IDENTICAL if not findings else EXIT_DIFFERENCES}"
            f" ({len(findings)} finding(s))"
        )
    return EXIT_IDENTICAL if not findings else EXIT_DIFFERENCES


def main(argv: Optional[Sequence[str]] = None) -> int:
    try:
        return run(argv)
    except SystemExit as exc:  # argparse errors
        code = int(exc.code) if isinstance(exc.code, int) else EXIT_USAGE
        return code if code in (0, 1) else EXIT_USAGE


if __name__ == "__main__":
    sys.exit(main())
