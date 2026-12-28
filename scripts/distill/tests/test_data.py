"""Unit tests for the cache-backed temporal augmentation pipeline."""

from __future__ import annotations

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

import numpy as np
from PIL import Image

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from common import PREPROCESS_VERSION, normalize_rgb, read_manifest
from data import (
    DistillationDataset,
    TeacherCache,
    jpeg_compression_proxy,
    manifest_temporal_pairs,
    no_loop_filter_proxy,
)


class DataPipelineTests(unittest.TestCase):
    def make_fixture(self, root: Path, frames: int = 7):
        rows = []
        for second in range(frames):
            name = f"frame-{second}.png"
            Image.new("RGB", (20, 16), (second * 20, 40, 200)).save(root / name)
            rows.append(
                {
                    "id": f"frame-{second}",
                    "path": name,
                    "shot": "shot-a",
                    "time_sec": second,
                }
            )
        manifest = root / "manifest.jsonl"
        manifest.write_text(
            "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
        )
        cache = root / "cache"
        cache.mkdir()
        values = np.random.default_rng(9).normal(size=(frames, 512)).astype(np.float32)
        values /= np.linalg.norm(values, axis=1, keepdims=True)
        np.save(cache / "shard-00000.npy", values)
        (cache / "metadata.json").write_text(
            json.dumps(
                {
                    "manifest_sha256": __import__("common").sha256(manifest),
                    "preprocessing_version": PREPROCESS_VERSION,
                    "dims": 512,
                    "shard_size": 4096,
                    "count": frames,
                }
            ),
            encoding="utf-8",
        )
        return manifest, cache, values

    def test_exact_rgb_normalization_layout(self):
        rgb = np.asarray([[[255, 128, 0], [0, 255, 128]]], dtype=np.uint8)
        value = normalize_rgb(rgb)
        expected = (np.float32(255) / (np.float32(255) * np.float32(0.229))) - np.float32(
            0.485
        ) / np.float32(0.229)
        self.assertEqual(value.shape, (3, 1, 2))
        self.assertAlmostEqual(float(value[0, 0, 0]), float(expected), places=6)

    def test_video_codec_proxies_change_pixels_and_preserve_shape(self):
        rgb = np.zeros((24, 32, 3), dtype=np.uint8)
        rgb[:, :, 0] = np.arange(32, dtype=np.uint8)[None, :] * 7
        rgb[:, :, 1] = np.arange(24, dtype=np.uint8)[:, None] * 9
        rgb[:, :, 2] = 113
        image = Image.fromarray(rgb, mode="RGB")
        jpeg = np.asarray(
            jpeg_compression_proxy(image, quality=12, subsampling=2), dtype=np.uint8
        )
        blocked = np.asarray(
            no_loop_filter_proxy(image, block_size=8, strength=0.65), dtype=np.uint8
        )
        self.assertEqual(jpeg.shape, rgb.shape)
        self.assertEqual(blocked.shape, rgb.shape)
        self.assertGreater(np.mean(np.abs(jpeg.astype(np.int16) - rgb)), 1.0)
        self.assertGreater(np.mean(np.abs(blocked.astype(np.int16) - rgb)), 1.0)

    def test_noref_jitter_selects_neighbor_around_nominal_temporal_partner(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, cache_dir, _ = self.make_fixture(root, frames=7)
            dataset = DistillationDataset(
                read_manifest(manifest),
                TeacherCache(cache_dir, manifest),
                input_size=32,
                temporal_seconds=(1, 5),
                temporal_jitter_seconds=(-0.7, 0.4),
            )
            with (
                mock.patch("data.random.choice", return_value=5),
                mock.patch("data.random.uniform", return_value=-0.7),
            ):
                self.assertEqual(dataset.temporal_partner(3), 4)
            dataset.cache.close()

    def test_cpu_augmentation_smoke_on_multiple_images(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, cache_dir, _ = self.make_fixture(root, frames=3)
            entries = read_manifest(manifest)
            cache = TeacherCache(cache_dir, manifest)
            dataset = DistillationDataset(entries, cache, input_size=32, attacks=True)
            for index in range(3):
                sample = dataset[index]
                self.assertEqual(tuple(sample["anchor"].shape), (3, 32, 32))
                self.assertEqual(tuple(sample["temporal"].shape), (3, 32, 32))
            cache.close()

    def test_temporal_pairs_stay_in_same_shot_and_one_to_five_seconds(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, _, _ = self.make_fixture(root)
            entries = read_manifest(manifest)
            pairs = manifest_temporal_pairs(entries)
            self.assertTrue(pairs)
            for left, right in pairs:
                self.assertEqual(entries[left].shot, entries[right].shot)
                self.assertGreaterEqual(entries[right].time_sec - entries[left].time_sec, 1)
                self.assertLessEqual(entries[right].time_sec - entries[left].time_sec, 5)

    def test_dataset_returns_two_augmented_views_and_cached_targets(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, cache_dir, expected = self.make_fixture(root)
            entries = read_manifest(manifest)
            cache = TeacherCache(cache_dir, manifest)
            dataset = DistillationDataset(entries, cache, input_size=32)
            row = dataset[3]
            self.assertEqual(tuple(row["anchor"].shape), (3, 32, 32))
            self.assertEqual(tuple(row["temporal"].shape), (3, 32, 32))
            self.assertTrue(row["temporal_valid"])
            np.testing.assert_allclose(row["teacher_anchor"].numpy(), expected[3])
            other = int(row["partner_index"])
            self.assertGreaterEqual(abs(other - 3), 1)
            self.assertLessEqual(abs(other - 3), 5)
            cache.close()

    def test_missing_temporal_positive_falls_back_without_masking(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, cache_dir, expected = self.make_fixture(root, frames=1)
            entries = read_manifest(manifest)
            dataset = DistillationDataset(
                entries, TeacherCache(cache_dir, manifest), input_size=32
            )
            row = dataset[0]
            self.assertFalse(row["temporal_valid"])
            self.assertEqual(row["partner_index"], 0)
            np.testing.assert_allclose(row["teacher_anchor"], expected[0])
            dataset.cache.close()

    def test_training_only_manifest_preserves_original_cache_index(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, cache_dir, expected = self.make_fixture(root, frames=2)
            rows = [json.loads(line) for line in manifest.read_text().splitlines()]
            rows[0]["training_inclusion"] = False
            rows[0]["source"] = "disc21"
            manifest.write_text(
                "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
            )
            metadata_path = cache_dir / "metadata.json"
            metadata = json.loads(metadata_path.read_text())
            metadata["manifest_sha256"] = __import__("common").sha256(manifest)
            metadata_path.write_text(json.dumps(metadata), encoding="utf-8")
            entries = read_manifest(manifest, training_only=True)
            self.assertEqual(len(entries), 1)
            self.assertEqual(entries[0].cache_index, 1)
            dataset = DistillationDataset(
                entries, TeacherCache(cache_dir, manifest), input_size=32
            )
            np.testing.assert_allclose(dataset[0]["teacher_anchor"], expected[1])
            dataset.cache.close()

    def test_training_only_manifest_refuses_a_non_boolean_inclusion_flag(self):
        # bool("false") is True: the excluded row used to enter training.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, _, _ = self.make_fixture(root, frames=2)
            rows = [json.loads(line) for line in manifest.read_text().splitlines()]
            rows[0]["training_inclusion"] = "false"
            manifest.write_text(
                "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
            )
            with self.assertRaisesRegex(ValueError, "training_inclusion"):
                read_manifest(manifest, training_only=True)
            self.assertEqual(len(read_manifest(manifest)), 2)


if __name__ == "__main__":
    unittest.main()
