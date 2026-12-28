"""Unit tests for stage_for_precise_eval.py manifest generation."""

from __future__ import annotations

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

DISTILL = Path(__file__).resolve().parents[1]
REPO_ROOT = DISTILL.parents[1]
sys.path.insert(0, str(DISTILL))

from common import sha256
from stage_for_precise_eval import (
    DEFAULT_PCA_DIMS,
    DEFAULT_PCA_FILE,
    DEFAULT_PCA_ID,
    default_model_id,
    extract_input_size,
    stage_model,
)


class _FakeRunner:
    def __init__(self, input_shape, output_shape=("batch", 512), input_name="input", output_name="output"):
        self.input_name = input_name
        self.output_name = output_name
        self.input_shape = input_shape
        self.output_shape = output_shape


class StageForPreciseEvalTests(unittest.TestCase):
    def test_default_model_id_normalizes_hyphens_and_appends_v1(self):
        self.assertEqual(
            default_model_id(Path("student-medium-256-ep30.onnx")),
            "student_medium_256_ep30_v1",
        )
        self.assertEqual(
            default_model_id(Path("student_small_224_v2.onnx")),
            "student_small_224_v2",
        )

    def test_extract_input_size_validates_square_rgb_nchw(self):
        self.assertEqual(extract_input_size(("batch", 3, 256, 256)), 256)
        self.assertEqual(extract_input_size((1, 3, 224, 224)), 224)
        with self.assertRaises(ValueError):
            extract_input_size(("batch", 3, 224, 256))
        with self.assertRaises(ValueError):
            extract_input_size(("batch", 1, 224, 224))
        with self.assertRaises(ValueError):
            extract_input_size(("batch", 3, "h", "w"))

    def test_stage_model_writes_schema_v1_manifest_with_default_pca(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_onnx = root / "student-medium-256-ep30.onnx"
            src_onnx.write_bytes(b"fake-onnx-payload")
            out_dir = root / "staged"

            with mock.patch(
                "stage_for_precise_eval.OnnxRunner",
                return_value=_FakeRunner(("batch", 3, 256, 256)),
            ):
                manifest = stage_model(
                    src_onnx,
                    out_dir,
                    model_id="student_medium256_ep30_v1",
                )

            written = json.loads((out_dir / "model.json").read_text(encoding="utf-8"))
            self.assertEqual(written, manifest)
            self.assertEqual(written["schema_version"], 1)
            self.assertEqual(written["model_id"], "student_medium256_ep30_v1")
            self.assertEqual(written["onnx_file"], "student-medium-256-ep30.onnx")
            self.assertEqual(written["onnx_sha256"], sha256(src_onnx))
            self.assertEqual(written["input"]["name"], "input")
            self.assertEqual(written["input"]["size"], 256)
            self.assertEqual(written["input"]["layout"], "nchw")
            self.assertEqual(written["output"], {"name": "output", "dims": 512})
            self.assertTrue((out_dir / "student-medium-256-ep30.onnx").is_file())
            self.assertTrue((out_dir / DEFAULT_PCA_FILE.name).is_file())
            self.assertEqual(
                written["pca"],
                {
                    "id": DEFAULT_PCA_ID,
                    "file": DEFAULT_PCA_FILE.name,
                    "sha256": sha256(DEFAULT_PCA_FILE),
                    "dims": DEFAULT_PCA_DIMS,
                },
            )

    def test_stage_model_supports_no_pca(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_onnx = root / "student-small-224.onnx"
            src_onnx.write_bytes(b"fake-small-onnx")
            out_dir = root / "staged-no-pca"

            with mock.patch(
                "stage_for_precise_eval.OnnxRunner",
                return_value=_FakeRunner(("batch", 3, 224, 224)),
            ):
                manifest = stage_model(
                    src_onnx,
                    out_dir,
                    model_id="student_small224_v1",
                    no_pca=True,
                )

            self.assertIsNone(manifest["pca"])
            self.assertEqual(manifest["input"]["size"], 224)
            self.assertFalse((out_dir / DEFAULT_PCA_FILE.name).exists())

    def test_stage_model_records_custom_tensor_names(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_onnx = root / "student.onnx"
            src_onnx.write_bytes(b"payload")

            with mock.patch(
                "stage_for_precise_eval.OnnxRunner",
                return_value=_FakeRunner(
                    ("batch", 3, 256, 256), input_name="image", output_name="descriptor"
                ),
            ):
                manifest = stage_model(src_onnx, root / "staged", model_id="student_v1", no_pca=True)

            self.assertEqual(manifest["input"]["name"], "image")
            self.assertEqual(manifest["output"], {"name": "descriptor", "dims": 512})

    def test_stage_model_rejects_bad_model_id_or_io(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_onnx = root / "student.onnx"
            src_onnx.write_bytes(b"payload")
            out_dir = root / "staged"

            with mock.patch(
                "stage_for_precise_eval.OnnxRunner",
                return_value=_FakeRunner(("batch", 3, 224, 224)),
            ):
                with self.assertRaises(ValueError):
                    stage_model(src_onnx, out_dir, model_id="bad/id")

            with mock.patch(
                "stage_for_precise_eval.OnnxRunner",
                return_value=_FakeRunner(("batch", 3, 224, 224), output_shape=("batch", 256)),
            ):
                with self.assertRaises(ValueError):
                    stage_model(src_onnx, out_dir, model_id="student_v1")


if __name__ == "__main__":
    unittest.main()
