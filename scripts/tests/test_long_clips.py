import sqlite3
import unittest

from scripts.research.long_clips import cases, score


class ClipTest(unittest.TestCase):
    def test_short_positives_and_negative_controls(self):
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE files(id INTEGER PRIMARY KEY,path,deleted_at);
            CREATE TABLE duplicate_group_members(file_id,group_id);
            INSERT INTO files VALUES (1,'source.mp4',NULL);
            INSERT INTO duplicate_group_members VALUES (1,1),(2,1),(6,1);
        """)
        db.executemany("INSERT INTO files(path) VALUES (?)",
                       [(f"{e}_{n}.mp4",) for e, _, n in cases(7200)])
        result = dict(score(db))
        self.assertEqual(result["clean_5.mp4"], "TP")
        self.assertEqual(result["negative_5.mp4"], "FP")
        self.assertEqual(result["clean_10.mp4"], "FN")

    def test_isolated_intervals(self):
        intervals = set()
        for effect, start, duration in cases(7200):
            self.assertEqual(start >= 7200, effect == "negative")
            self.assertLessEqual(start + duration, 7320 if effect == "negative" else 7200)
            span = range(start, start + duration)
            self.assertTrue(intervals.isdisjoint(span))
            intervals.update(span)
        self.assertEqual(len(intervals), 5 * (5 + 10 + 15 + 30))
