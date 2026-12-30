"""Run with python -B -m unittest discover -s docs/research/gpu-b94f6c62."""

import unittest

from profile_summary import summarize


class SummaryTests(unittest.TestCase):
    profile = (
        "2026-12-30T00:00:01.123456Z INFO dupesift_profile: split-noref pipeline profile "
        "inferred_frames=3 wall_ms=10 ffmpeg_read_wait_ms=7 onnx_infer_ms=4 "
        "batch_hist=1:1/1.00,2:1/3.00"
    )
    passed = "2026-12-30T00:00:02Z INFO GPU inference check passed elapsed_ms=1500"

    def summary(self, *lines):
        return summarize(lines, {"elapsed_to_idle_seconds": 2}, {
            "total_positives": 0, "total_negatives": 0,
            "detected_positives": 0, "false_positives": 0,
        })

    def test_pass_after_input_is_not_gpu_evidence(self):
        row = self.summary(self.profile, self.passed)
        self.assertTrue(row["all_ended_before_pass"])
        self.assertFalse(row["has_both_classes"])
        self.assertEqual(row["batch_hist"], {1: 1, 2: 1})
        self.assertEqual(row["read_wait_pct"], 70)

    def test_time_order_not_log_order(self):
        later = self.profile.replace("00:00:01", "00:00:03")
        row = self.summary(later, self.passed, self.profile)
        self.assertFalse(row["all_ended_before_pass"])
        self.assertEqual(row["ended_before_first_pass"], 1)
        self.assertEqual(row["frames"], 6)

    def test_no_pass(self):
        self.assertIsNone(self.summary(self.profile)["all_ended_before_pass"])

    def test_reject_partial_data(self):
        for line in (self.passed, self.profile.replace("frames=3", "frames=5")):
            with self.assertRaises(ValueError):
                self.summary(line)
