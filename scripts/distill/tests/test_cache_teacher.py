"""Unit tests for teacher cache resume safety."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
import tempfile
import unittest

import numpy as np
from PIL import Image

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from cache_teacher import build_cache
from common import EMBEDDING_DIMS


class TeacherCacheResumeTests(unittest.TestCase):
    def test_shards_without_metadata_are_not_reused(self):
        # A folder with shards but no metadata.json used to get fresh metadata, after which
        # the old shards (from an unknown teacher) were skipped as already complete.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            Image.new("RGB", (8, 8), (10, 20, 30)).save(root / "a.png")
            manifest = root / "manifest.jsonl"
            manifest.write_text(json.dumps({"id": "a", "path": "a.png"}) + "\n", encoding="utf-8")
            model = root / "teacher.onnx"
            model.write_bytes(b"synthetic teacher")
            cache_dir = root / "cache"
            cache_dir.mkdir()
            np.save(cache_dir / "shard-00000.npy", np.zeros((1, EMBEDDING_DIMS), np.float32))
            args = argparse.Namespace(
                manifest=manifest,
                teacher_model=model,
                cache_dir=cache_dir,
                shard_size=4096,
                device="cpu",
                intra_threads=1,
                batch_size=1,
            )
            with self.assertRaisesRegex(ValueError, "no metadata"):
                build_cache(args)
            self.assertFalse((cache_dir / "metadata.json").exists())


if __name__ == "__main__":
    unittest.main()
