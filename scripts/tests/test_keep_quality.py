import csv
import json
from pathlib import Path
import runpy
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

quality = runpy.run_path(str(Path(__file__).resolve().parents[1] / "keep-quality.py"))


class KeepQuality(unittest.TestCase):
    def test_extended_pairs_preserve_parent_direction(self):
        inputs = {name: Path(name) for name in quality["SOURCES"]}
        rows, truth = [], []
        with patch("subprocess.run") as run:
            run.return_value.stderr = b"SSIM All:0.91 (10)"
            quality["extra_pairs"]("ffmpeg", inputs, Path("out"), rows, truth)
        self.assertEqual(len(rows), 20)
        self.assertEqual(len({case for case, _, _ in truth}), 10)
        calls = [c.args[0] for c in run.call_args_list if "-lavfi" not in c.args[0]]
        for (_, parent, child), args in zip(truth, calls[1::2], strict=True):
            self.assertEqual(args[args.index("-i")+1], str(Path("out")/parent))
            self.assertEqual(args[-1], str(Path("out")/child))

    def test_truth_tracks_the_actual_transcode_parent(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "sources").mkdir()
            for stem in quality["SOURCES"]:
                (root / "sources" / (stem + ".mp4")).touch()
            config = root / "config.json"
            config.write_text('{"corpora": {}}', encoding="utf-8")
            with patch("subprocess.run") as run:
                quality["generate"](root, config)
            corpus = root / "corpus_keep_quality"
            with (corpus / "keep.tsv").open(encoding="utf-8") as f:
                pairs = list(csv.reader(f, delimiter="\t"))
            self.assertEqual(len(pairs), 25)
            self.assertEqual(len({name for _, a, b in pairs for name in (a, b)}), 50)
            for (_, original, derivative), call in zip(pairs, run.call_args_list[1::2], strict=True):
                args = call.args[0]
                self.assertEqual(args[args.index("-i") + 1], str(corpus / original))
                self.assertEqual(args[-1], str(corpus / derivative))
            self.assertEqual(json.loads(config.read_text())["corpora"], {})

    def test_missing_unset_and_mixed_are_not_correct(self):
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE files(id, path, deleted_at);
            CREATE TABLE duplicate_groups(id, trust_level, best_file_id);
            CREATE TABLE duplicate_group_members(group_id, file_id);
            INSERT INTO files VALUES (1,'/video/a',NULL),(2,'/video/b',NULL),(3,'/video/c',NULL);
            INSERT INTO duplicate_group_members VALUES (1,1),(1,2);
        """)

        def status():
            return next(quality["evaluate"](db, [("test", "a", "b")]))[2]

        self.assertEqual(status(), "missing")
        db.execute("INSERT INTO duplicate_groups VALUES(1,'VERY_LIKELY',NULL)")
        self.assertEqual(status(), "unset")
        db.execute("UPDATE duplicate_groups SET best_file_id=2")
        self.assertEqual(status(), "wrong")
        db.execute("UPDATE duplicate_groups SET best_file_id=1")
        self.assertEqual(status(), "correct")
        db.execute("INSERT INTO duplicate_group_members VALUES(1,3)")
        self.assertEqual(status(), "mixed")

    def test_multi_member_group_accepts_only_references_from_one_source(self):
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE files(id, path, deleted_at);
            CREATE TABLE duplicate_groups(id, trust_level, best_file_id);
            CREATE TABLE duplicate_group_members(group_id, file_id);
            INSERT INTO files VALUES (1,'/v/a',NULL),(2,'/v/b',NULL),(3,'/v/c',NULL),(4,'/v/d',NULL);
            INSERT INTO duplicate_groups VALUES(1,'VERY_LIKELY',3);
            INSERT INTO duplicate_group_members VALUES (1,1),(1,2),(1,3),(1,4);
        """)
        truth = [("sharp", "a", "b"), ("down", "c", "d")]
        families = dict.fromkeys("abcd", "src")

        def statuses():
            return [s for _, _, s in quality["evaluate"](db, truth, families)]

        self.assertEqual(statuses(), ["correct", "correct"])
        db.execute("UPDATE duplicate_groups SET best_file_id=2")
        self.assertEqual(statuses(), ["wrong", "wrong"])
        db.execute("UPDATE duplicate_groups SET best_file_id=NULL")
        self.assertEqual(statuses(), ["unset", "unset"])
        families["c"] = families["d"] = "other"
        self.assertEqual(statuses(), ["mixed", "mixed"])
