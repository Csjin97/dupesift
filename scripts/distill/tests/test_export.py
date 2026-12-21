"""ONNX export contract and parity tests; no pretrained weights are downloaded."""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

import numpy as np
import onnx
import torch

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from common import OnnxRunner
from export import export_checkpoint
from model import StudentDescriptor


class ExportContractTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.model = StudentDescriptor("small", pretrained=False).eval()

    def test_export_has_product_names_dynamic_batch_512d_and_parity(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            checkpoint = root / "student.pt"
            torch.save(
                {
                    "model": self.model.state_dict(),
                    "config": {
                        "backbone": "small",
                        "input_size": 224,
                        "output_dims": 512,
                    },
                },
                checkpoint,
            )
            destination = root / "student.onnx"
            metadata = export_checkpoint(checkpoint, destination, input_size=224)
            graph = onnx.load(str(destination))
            self.assertEqual(graph.graph.input[0].name, "input")
            self.assertEqual(graph.graph.output[0].name, "output")
            self.assertEqual(
                [dimension.dim_value for dimension in graph.graph.output[0].type.tensor_type.shape.dim][1:],
                [512],
            )
            runner = OnnxRunner(destination, "cpu")
            sample = torch.zeros((2, 3, 224, 224), dtype=torch.float32)
            output = runner.run(sample.numpy())
            self.assertEqual(output.shape, (2, 512))
            np.testing.assert_allclose(
                np.linalg.norm(output, axis=1), np.ones(2), atol=1e-5
            )
            self.assertLess(metadata["torch_onnx_max_abs_error"], 1e-3)


if __name__ == "__main__":
    unittest.main()
