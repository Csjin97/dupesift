"""Embedding-agreement report used by the QAT A2 gate."""

from __future__ import annotations

from pathlib import Path
import sys
import unittest

import numpy as np

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from compare_models import compare


class CompareTests(unittest.TestCase):
    def test_reports_cosine_distribution_and_worst_frames_by_name_only(self):
        reference = np.eye(4, 8, dtype=np.float32)
        candidate = reference.copy()
        candidate[2] = np.array([1, 0, 1, 0, 0, 0, 0, 0], dtype=np.float32)
        paths = [Path(f"/private/user/frame-{index}.png") for index in range(4)]
        report = compare(reference, candidate, paths, worst=1)
        self.assertEqual(report["frames"], 4)
        self.assertAlmostEqual(report["cosine"]["min"], float(np.sqrt(0.5)), places=6)
        self.assertEqual(report["worst_frames"], [{"frame": "frame-2.png", "cosine": report["cosine"]["min"]}])

    def test_shape_mismatch_is_an_error(self):
        with self.assertRaises(ValueError):
            compare(np.zeros((2, 4)), np.zeros((2, 5)), [Path("a"), Path("b")], worst=1)


if __name__ == "__main__":
    unittest.main()
