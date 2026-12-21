"""Pure helpers of the A4 model-speed bench."""

from __future__ import annotations

import argparse
from pathlib import Path
import sys
import unittest

import numpy as np

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from bench_models import cosine_stats, parse_int_list, time_summary


class BenchHelperTests(unittest.TestCase):
    def test_parse_int_list_rejects_empty_and_non_positive(self):
        self.assertEqual(parse_int_list("1, 8,16"), [1, 8, 16])
        for bad in ("", "0", "4,-1"):
            with self.assertRaises(argparse.ArgumentTypeError):
                parse_int_list(bad)

    def test_time_summary_is_per_frame_median_and_best(self):
        summary = time_summary([100.0, 300.0, 200.0], frames=10)
        self.assertEqual(summary, {"median_ms_per_frame": 20.0, "best_ms_per_frame": 10.0, "passes": 3})

    def test_cosine_stats_flags_divergent_rows(self):
        reference = np.eye(2, 4, dtype=np.float32)
        candidate = reference.copy()
        candidate[1] = np.array([0, 1, 1, 0], dtype=np.float32)
        stats = cosine_stats(reference, candidate)
        self.assertAlmostEqual(stats["min"], float(np.sqrt(0.5)), places=6)
        with self.assertRaises(ValueError):
            cosine_stats(np.zeros((2, 4)), np.zeros((2, 5)))


if __name__ == "__main__":
    unittest.main()
