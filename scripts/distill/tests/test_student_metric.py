"""Temporal collision probes use only within-video comparisons."""

from pathlib import Path
import sys
import unittest

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from student_metric import measure, report


class MetricTests(unittest.TestCase):
    def test_ten_same_offset_votes_and_nonoverlap(self):
        rows = np.eye(24, dtype=np.float32)
        self.assertIsNone(measure(rows[:23]))
        self.assertEqual(measure(rows)[0], 0)
        rows[12:21] = rows[:9]
        self.assertEqual(measure(rows)[0], 0)
        rows[21] = 3 * rows[9]
        self.assertEqual(measure(rows)[0], 1)

    def test_macro_average_and_same_input_only(self):
        unique = np.eye(24, dtype=np.float32)
        flat = np.ones((36, 24), dtype=np.float32)
        inputs = {"a": unique, "b": flat}
        scores = report({"candidate": inputs.items(), "base": inputs.items()})
        self.assertEqual(scores["models"]["base"]["collision"], 0.5)
        with self.assertRaises(ValueError):
            report({"base": inputs.items(), "missing": [("a", unique)]})

    def test_invalid_vectors_and_empty_probe_fail(self):
        with self.assertRaises(ValueError):
            measure(np.zeros((24, 8)))
        with self.assertRaises(ValueError):
            report({"model": [("a", np.eye(12))]})
