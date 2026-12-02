#!/usr/bin/env python3
"""Unit tests for tools/calibrate_mic_offset.py."""

import unittest

import calibrate_mic_offset as cal


class TestCalibrateMicOffset(unittest.TestCase):
    def test_prefers_raw_keyword_source_over_post_offset_wake_claim(self) -> None:
        events = [
            {"ts_ms": 2000, "kind": "keyword_source", "device": "dot2-c", "rms_dbfs": -34.0},
            {"ts_ms": 2001, "kind": "wake_claim", "device": "dot2-c", "rms_dbfs": -24.56},
            {"ts_ms": 3000, "kind": "keyword_source", "device": "dot2-c", "rms_dbfs": -33.5},
            {"ts_ms": 3001, "kind": "keyword_source", "device": "dot2-d", "rms_dbfs": -20.0},
        ]
        samples = cal.extract_rms_samples(events, "dot2-c", current_offset_db=9.44)
        self.assertEqual(samples, [-34.0, -33.5])

    def test_fallback_uses_raw_rms_dbfs_or_subtracts_current_offset(self) -> None:
        events = [
            {
                "ts_ms": 2000,
                "kind": "wake_claim",
                "device": "dot2-c",
                "rms_dbfs": -24.56,
                "raw_rms_dbfs": -34.0,
                "mic_gain_offset_db": 9.44,
            },
            {
                "ts_ms": 3000,
                "kind": "wake_claim",
                "device": "dot2-c",
                "rms_dbfs": -23.56,
            },
        ]
        samples = cal.extract_rms_samples(events, "dot2-c", current_offset_db=9.44)
        self.assertEqual(len(samples), 2)
        self.assertAlmostEqual(samples[0], -34.0, places=2)
        self.assertAlmostEqual(samples[1], -33.0, places=2)

    def test_reads_top_level_claims_and_ignores_passive_claims(self) -> None:
        events = [
            {
                "ts_ms": 5000,
                "kind": "arbitration_won",
                "device": "dot2-d",
                "claims": [
                    {"device": "dot2-d", "word": "你好小瑞", "rms_dbfs": -28.0},
                    {"device": "dot2-c", "word": "", "rms_dbfs": -16.5},
                ],
            }
        ]
        self.assertEqual(cal.extract_rms_samples(events, "dot2-d"), [-28.0])
        self.assertEqual(cal.extract_rms_samples(events, "dot2-c"), [])

    def test_since_ms_filters_stale_events(self) -> None:
        events = [
            {"ts_ms": 1000, "kind": "keyword_source", "device": "dot2-d", "rms_dbfs": -45.0},
            {"ts_ms": 5000, "kind": "keyword_source", "device": "dot2-d", "rms_dbfs": -22.0},
        ]
        self.assertEqual(cal.extract_rms_samples(events, "dot2-d", since_ms=3000), [-22.0])

    def test_high_offset_legacy_post_offset_sample_not_dropped(self) -> None:
        events = [
            {"ts_ms": 6000, "kind": "wake_claim", "device": "dot2-e", "rms_dbfs": 14.0},
        ]
        samples = cal.extract_rms_samples(events, "dot2-e", current_offset_db=11.0)
        self.assertEqual(len(samples), 1)
        self.assertAlmostEqual(samples[0], 3.0, places=2)


if __name__ == "__main__":
    unittest.main()
