"""Hard-negative mining, loading, dataset keys, and loss tests."""

from __future__ import annotations

import gc
import json
from pathlib import Path
import sys
import tempfile
import unittest

import numpy as np
import torch
import torch.nn.functional as F
from PIL import Image

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from common import PREPROCESS_VERSION, ManifestEntry, read_manifest, sha256
from data import DistillationDataset, TeacherCache
from hard_negatives import load_hard_negatives, mine
from train import hard_negative_loss


def entry(index: int, shot: str, time_sec: float, **metadata) -> ManifestEntry:
    return ManifestEntry(
        index=index,
        cache_index=index,
        identifier=f"row-{index}",
        path=Path(f"row-{index}.png"),
        shot=shot,
        time_sec=time_sec,
        metadata=metadata,
    )


def unit(*values: float) -> np.ndarray:
    vector = np.zeros(8, dtype=np.float32)
    vector[: len(values)] = values
    return vector / np.linalg.norm(vector)


class MiningTests(unittest.TestCase):
    def test_same_shot_needs_the_minimum_gap_and_respects_the_cosine_band(self):
        entries = [
            entry(0, "talk", 0),
            entry(1, "talk", 3),  # inside the temporal-positive window
            entry(2, "talk", 120),  # hard negative
            entry(3, "talk", 240),  # near-identical: a true repeat, skipped
            entry(4, "talk", 360),  # too dissimilar: easy negative
        ]
        teacher = np.stack(
            [
                unit(1.0, 0.0),
                unit(1.0, 0.05),
                unit(1.0, 0.75),
                unit(1.0, 0.01),
                unit(0.0, 1.0),
            ]
        )
        rows = mine(
            entries,
            teacher,
            min_gap_sec=60,
            min_teacher_cosine=0.55,
            max_teacher_cosine=0.95,
            per_anchor=3,
        )
        anchor_zero = [row for row in rows if row["anchor"] == "row-0"]
        self.assertEqual([row["negative"] for row in anchor_zero], ["row-2"])
        self.assertEqual(anchor_zero[0]["relation"], "same_shot")

    def test_series_pairs_cross_shots_and_unrelated_shots_never_pair(self):
        entries = [
            entry(0, "ep1", 0, series="show"),
            entry(1, "ep2", 0, series="show"),
            entry(2, "other", 0),
        ]
        teacher = np.stack([unit(1.0, 0.3), unit(1.0, 0.5), unit(1.0, 0.4)])
        rows = mine(
            entries,
            teacher,
            min_gap_sec=60,
            min_teacher_cosine=0.5,
            max_teacher_cosine=0.999,
            per_anchor=2,
        )
        pairs = {(row["anchor"], row["negative"], row["relation"]) for row in rows}
        self.assertEqual(
            pairs,
            {("row-0", "row-1", "same_series"), ("row-1", "row-0", "same_series")},
        )

    def test_chunked_rows_match_unchunked(self):
        rng = np.random.default_rng(3)
        entries = [entry(index, "talk", index * 70.0) for index in range(9)]
        teacher = rng.normal(size=(9, 8)).astype(np.float32) + 2.0
        arguments = dict(
            min_gap_sec=60, min_teacher_cosine=0.0, max_teacher_cosine=1.1, per_anchor=2
        )
        self.assertEqual(
            mine(entries, teacher, chunk_rows=2, **arguments),
            mine(entries, teacher, **arguments),
        )


class LoadingTests(unittest.TestCase):
    def write_pairs(self, root: Path, rows: list[dict]) -> Path:
        path = root / "pairs.jsonl"
        path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")
        return path

    def test_unknown_ids_fail_unless_a_subset_allows_missing(self):
        entries = [entry(0, "a", 0), entry(1, "a", 100)]
        with tempfile.TemporaryDirectory() as temporary:
            path = self.write_pairs(
                Path(temporary),
                [
                    {"anchor": "row-0", "negative": "row-1"},
                    {"anchor": "row-0", "negative": "row-9"},
                ],
            )
            with self.assertRaises(ValueError):
                load_hard_negatives(path, entries)
            mapping, skipped = load_hard_negatives(path, entries, allow_missing=True)
            self.assertEqual(mapping, {0: [1]})
            self.assertEqual(skipped, 1)


class DatasetTests(unittest.TestCase):
    def test_dataset_adds_negative_keys_only_when_enabled(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            rows = []
            for second in (0, 100):
                name = f"frame-{second}.png"
                Image.new("RGB", (20, 16), (second, 40, 200)).save(root / name)
                rows.append({"id": f"f{second}", "path": name, "shot": "s", "time_sec": second})
            manifest = root / "manifest.jsonl"
            manifest.write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
            cache_dir = root / "cache"
            cache_dir.mkdir()
            values = np.eye(2, 512, dtype=np.float32)
            np.save(cache_dir / "shard-00000.npy", values)
            (cache_dir / "metadata.json").write_text(
                json.dumps(
                    {
                        "manifest_sha256": sha256(manifest),
                        "preprocessing_version": PREPROCESS_VERSION,
                        "dims": 512,
                        "shard_size": 4096,
                        "count": 2,
                    }
                ),
                encoding="utf-8",
            )
            entries = read_manifest(manifest)
            cache = TeacherCache(cache_dir, manifest)
            plain = DistillationDataset(entries, cache, input_size=16, attacks=False)
            self.assertNotIn("negative", plain[0])
            mined = DistillationDataset(
                entries, cache, input_size=16, attacks=False, hard_negatives={0: [1]}
            )
            item = mined[0]
            self.assertTrue(item["negative_valid"])
            torch.testing.assert_close(item["teacher_negative"], torch.from_numpy(values[1]))
            self.assertFalse(mined[1]["negative_valid"])
            with self.assertRaises(ValueError):
                DistillationDataset(
                    entries, cache, input_size=16, attacks=False, hard_negatives={0: [5]}
                )
            # Release the shard memmap so Windows can delete the temporary directory.
            del plain, mined, item
            cache.close()
            gc.collect()


class LossTests(unittest.TestCase):
    def test_hinge_counts_only_valid_pairs_above_margin(self):
        anchor = F.normalize(torch.tensor([[1.0, 0.0], [1.0, 0.0], [1.0, 0.0]]), dim=1)
        negative = F.normalize(torch.tensor([[1.0, 1.0], [0.0, 1.0], [1.0, 0.0]]), dim=1)
        teacher = negative.clone()
        valid = torch.tensor([True, True, False])
        hinge, point, metrics = hard_negative_loss(
            anchor, negative, teacher, valid, margin=0.5
        )
        expected = (torch.tensor(2.0).rsqrt() - 0.5) / 2  # pair 0 active, pair 1 below
        torch.testing.assert_close(hinge, expected)
        torch.testing.assert_close(point, torch.tensor(0.0), atol=1e-6, rtol=0)
        self.assertEqual(metrics["negative_pairs"], 2)
        self.assertAlmostEqual(metrics["negative_active_share"], 0.5)

    def test_no_valid_pairs_is_a_zero_with_a_graph(self):
        anchor = torch.ones((2, 4), requires_grad=True)
        hinge, point, metrics = hard_negative_loss(
            anchor, anchor * 1.0, anchor.detach(), torch.zeros(2, dtype=torch.bool), margin=0.5
        )
        (hinge + point).backward()
        self.assertEqual(float(hinge), 0.0)
        self.assertEqual(metrics["negative_pairs"], 0)


if __name__ == "__main__":
    unittest.main()
