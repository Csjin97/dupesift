import sqlite3
import unittest

from scripts.research.scale_ivf import summarize, playlists, calibrated_plans


class ScaleTest(unittest.TestCase):
    def test_manifest_keeps_one_moving_copy_and_drops_static_shots(self):
        import numpy as np
        from scripts.research.scale_ivf import distinct_shots
        moving = np.arange(12, dtype="f") * 10
        shots = [(1, moving), (2, moving + 6), (3, moving[::-1]), (4, moving * 0)]
        self.assertEqual(list(distinct_shots(shots)), [1, 3])

    def test_calibration_creates_known_dup_and_clip_pairs(self):
        pool = [(i, j) for i in range(100) for j in range(15)]
        plans = list(calibrated_plans(pool, 60, 24))
        self.assertEqual(plans, list(calibrated_plans(pool, 60, 24)))
        overlaps = []
        for i, plan in enumerate(plans):
            self.assertEqual(len({s for s, _ in plan}), 24)
            overlaps.extend(len(set(plan).intersection(p)) for p in plans[:i])
        self.assertEqual(sorted(n for n in overlaps if n > 4), [16]*6 + [24]*3)

    def test_real_shots_are_reproducible_and_overlap_is_bounded(self):
        pool = [(i // 80, i % 80) for i in range(1120)]
        plans = list(playlists(pool, 60, 24))
        self.assertEqual(plans, list(playlists(pool, 60, 24)))
        for i, plan in enumerate(plans):
            self.assertEqual(len(set(plan)), 24)
            self.assertTrue(all(len(set(plan).intersection(p)) <= 5 for p in plans[:i]))
        with self.assertRaises(ValueError):
            list(playlists(pool[:4], 2, 24))


    def test_counts_are_weighted_and_ambiguous_sizes_are_unassigned(self):
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE files(size_bytes,path,deleted_at);
            INSERT INTO files VALUES (10,'a_g12_1.mp4',NULL),(10,'b_g240_2.mp4',NULL);
            CREATE TABLE near_band_postings(band,band_value);
            INSERT INTO near_band_postings VALUES (1,2),(1,2),(2,2);
            CREATE TABLE learned_embeddings(sample_count,status);
            INSERT INTO learned_embeddings VALUES (144,'DONE'),(7,'DONE'),(0,'FAILED');
        """)
        report = summarize(db, [
            "near_input=4 near_pass=2", "near_input=1 near_pass=1",
            "generation_conflicts=2 reruns=3", "\x1b[2mivf_rebuild_us\x1b[0m=17",
            "file index stage profile codec=Hevc size_bytes=10 decode_ms=43",
            "split-noref pipeline profile size_bytes=10 wall_ms=30.5 onnx_infer_ms=21.7",
        ])
        self.assertEqual(report["windows"], 36)
        self.assertEqual(report["max_bucket"], 2)
        self.assertEqual(report["rejection_fraction"]["near"], 0.4)
        self.assertEqual(report["totals"]["generation_conflicts"], 2)
        self.assertEqual(report["totals"]["reruns"], 3)
        self.assertEqual(report["totals"]["ivf_rebuild_us"], 17)
        self.assertEqual(report["pipeline_by_codec_and_gop_limit"]["Hevc_gunknown"]["onnx_infer_ms"], 21.7)
        self.assertEqual(report["decode_by_codec_and_gop_limit"]["Hevc_gunknown"]["decode_ms"], 43)
