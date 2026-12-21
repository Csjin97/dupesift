"""Canonical ground-truth boundary and scoring regression tests."""

import json
import re
import sqlite3
import subprocess
import tempfile
import unittest
from pathlib import Path

try:
    from . import common, download_fivr, download_vcsl
    from .run_comparison import run_eval_real
except ImportError:
    import common
    import download_fivr
    import download_vcsl
    from run_comparison import run_eval_real


REPO = Path(__file__).resolve().parents[2]
DB_SRC = REPO / "crates" / "dupesift-db" / "src"


def _no_blob_hash(_data):
    # Only fingerprint triggers call it, and these fixtures insert no fingerprints.
    raise RuntimeError("dupesift_blob_hash is not available in the Python fixture")


def create_product_db(db_path: Path) -> sqlite3.Connection:
    """Builds an empty DB with the product's own migrations, so eval_real opens it like a real run.

    The list (version, name, file) is read from migrations.rs instead of copied, so a new migration
    is picked up without editing this test.
    """
    source = (DB_SRC / "migrations.rs").read_text(encoding="utf-8")
    migrations = re.findall(
        r'version:\s*(\d+),\s*name:\s*"([^"]+)",\s*sql:\s*include_str!\("([^"]+)"\)', source)
    if not migrations:
        raise AssertionError("no migrations found in migrations.rs")
    conn = sqlite3.connect(str(db_path))
    conn.create_function("dupesift_blob_hash", 1, _no_blob_hash)
    conn.execute(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL,"
        " applied_at INTEGER NOT NULL) STRICT")
    for version, name, file in migrations:
        conn.executescript((DB_SRC / file).read_text(encoding="utf-8"))
        conn.execute("INSERT INTO schema_migrations VALUES (?, ?, 1)", (int(version), name))
    conn.commit()
    return conn


def fivr_row(a, b, label):
    return {"query_id": a, "target_id": b, "label": label}


def vcsl_row(a, b):
    return {"query_id": a, "reference_id": b, "query_set": "ac92d0ea"}


class GroundTruthTests(unittest.TestCase):
    def score(self, gt, dataset, pairs):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "ground_truth.json"
            path.write_text(json.dumps(gt), encoding="utf-8")
            db_path = Path(directory) / "dupesift.db"
            conn = create_product_db(db_path)
            vids = ["a", "b", "c", "d", "e", "f"]
            for i, vid in enumerate(vids):
                path_text = f"/test/{vid}.mp4"
                conn.execute(
                    "INSERT INTO files (id, path, path_key, size_bytes, mtime_ns, first_seen_at, last_seen_at)"
                    " VALUES (?, ?, ?, 0, 0, 0, 0)", (i + 1, path_text, path_text))
            for gid, ((a, b), meta) in enumerate(pairs.items(), 1):
                kind = meta.get("kind", "Near")
                trust = "EXACT" if kind == "Exact" else ("VERY_LIKELY" if kind in ("Near", "Whole") else "POSSIBLE")
                non_trans = 1 if kind == "Whole" else 0
                conn.execute(
                    "INSERT INTO duplicate_groups (id, trust_level, created_at, updated_at, non_transitive)"
                    " VALUES (?, ?, 0, 0, ?)", (gid, trust, non_trans))
                for member in (a, b):
                    if member in vids:
                        conn.execute("INSERT OR IGNORE INTO duplicate_group_members VALUES (?, ?)",
                                     (gid, vids.index(member) + 1))
            conn.commit()
            conn.close()
            return run_eval_real(db_path, path, dataset)

    def test_fivr_unique_denominators_and_ds_cs_resolution(self):
        gt = {
            "positive_pairs": [fivr_row("a", "b", "ND"), fivr_row("b", "a", "ND")],
            "hard_negative_pairs": [fivr_row("c", "d", "CS"), fivr_row("d", "c", "DS"),
                                    fivr_row("c", "d", "DS"), fivr_row("e", "f", "IS"),
                                    fivr_row("f", "e", "IS")],
        }
        normalized = common.normalize_ground_truth(gt, "fivr")
        self.assertEqual(normalized["original_annotations"]["hard_negative_pairs"], gt["hard_negative_pairs"])
        self.assertEqual(normalized, common.normalize_ground_truth(normalized, "fivr"))
        result = self.score(gt, "fivr", {("a", "b"): {"kind": "Near"}, ("c", "d"): {"kind": "Partial"},
                                         ("e", "f"): {"kind": "Near"}})
        self.assertEqual((result["total_nd"], result["total_ds"], result["total_true_neg"]), (1, 1, 1))
        self.assertEqual((result["detected_nd"], result["detected_ds"], result["false_positives"]), (1, 1, 1))

    def test_fivr_other_conflicts_rejected(self):
        for first, second in [("ND", "DS"), ("ND", "CS"), ("ND", "IS"), ("DS", "IS"), ("CS", "IS")]:
            with self.subTest(labels=(first, second)):
                gt = {"positive_pairs": [], "hard_negative_pairs": []}
                for label, a, b in [(first, "a", "b"), (second, "b", "a")]:
                    gt["positive_pairs" if label == "ND" else "hard_negative_pairs"].append(fivr_row(a, b, label))
                with self.assertRaisesRegex(ValueError, "Conflicting"):
                    common.normalize_ground_truth(gt, "fivr")

    def test_vcsl_unique_pairs_self_exclusions_and_axes(self):
        row = {**vcsl_row("b", "a"), "boxes": [[1, 2, 3, 4]]}
        gt = {"positive_pairs": [row, vcsl_row("a", "b"), vcsl_row("a", "a")],
              "negative_pairs": [vcsl_row("c", "d"), vcsl_row("d", "c"), vcsl_row("b", "b")]}
        normalized = common.normalize_ground_truth(gt, "vcsl")
        self.assertEqual(normalized["positive_pairs"], [row])
        result = self.score(gt, "vcsl", {("a", "b"): {"kind": "Near"}, ("a", "a"): {"kind": "Exact"},
                                         ("c", "d"): {"kind": "Partial"}})
        self.assertEqual((result["total_positives"], result["total_negatives"], result["excluded_self_pairs"]), (1, 1, 2))
        self.assertEqual(result["category_stats"]["news"]["total"], 1)
        self.assertEqual((result["detected_positives"], result["unlabeled_count"]), (1, 0))
        self.assertEqual(result["false_positives"], 1)

    def test_vcsl_conflicting_labels_rejected(self):
        with self.assertRaisesRegex(ValueError, "Conflicting"):
            common.normalize_ground_truth({"positive_pairs": [vcsl_row("a", "b")],
                                           "negative_pairs": [vcsl_row("b", "a")]}, "vcsl")

    def test_missing_ground_truth_source_is_error(self):
        for dataset, gt in [('vcsl', {'positive_pairs':[vcsl_row('a','missing')], 'negative_pairs':[]}),
                            ('fivr', {'positive_pairs':[fivr_row('a','missing','ND')], 'hard_negative_pairs':[]})]:
            with self.subTest(dataset=dataset):
                with self.assertRaises(subprocess.CalledProcessError) as caught:
                    self.score(gt, dataset, {})
                # The scorer's own refusal, not any failure (e.g. a DB it cannot open).
                self.assertIn("Missing ground-truth source files", caught.exception.stderr or "")

    def test_download_generators_use_boundary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            videos = {}
            for vid in ("a", "b"):
                path = root / (vid + ".mp4")
                path.touch()
                videos[vid] = {"success": True, "file_path": str(path)}
            path = download_fivr.generate_ground_truth(root, ["a", "b"],
                {"a": {"DS": ["b"]}, "b": {"CS": ["a"]}}, videos)
            gt = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual([r["label"] for r in gt["hard_negative_pairs"]], ["DS"])
            self.assertEqual(len(gt["original_annotations"]["hard_negative_pairs"]), 2)
            (root / "label_file_uuid_total.json").write_text(json.dumps({"a-b": [[1, 2, 3, 4]], "a-a": []}), encoding="utf-8")
            (root / "pair_file_test.csv").write_text("query,reference\nb,a\nb,b\n", encoding="utf-8")
            path = download_vcsl.generate_ground_truth(root, root, videos, ["ac92d0ea"],
                {"test": {"ac92d0ea": ["a-b", "a-b", "b-a", "a-a"]}})
            gt = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual((gt["total_positive_pairs"], gt["total_negative_pairs"], gt["excluded_self_pairs"]), (1, 0, 2))
            self.assertEqual(len(gt["original_annotations"]["positive_pairs"]), 4)


if __name__ == "__main__":
    unittest.main()
