"""QAT fold/fake-quant/checkpoint/QDQ-export tests; no pretrained weights are downloaded."""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

import numpy as np
import torch
from torch import nn
from PIL import Image

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

import onnx

from export import (
    _path_names,
    export_checkpoint,
    match_qat_nodes,
    observer_overrides,
    quantize_qdq,
    verify_qdq_coverage,
)
from import_onnx import import_onnx, parity
from model import StudentDescriptor, load_checkpoint_model
from qat import (
    ActivationFakeQuant,
    QatConfig,
    QatConv2d,
    QatPoolInput,
    QuantizedOutput,
    activation_quantizers,
    fake_quantize_bias,
    fake_quantize_weight,
    fold_batch_norms,
    freeze_observers,
    input_quantizer,
    observers_frozen,
    prepare_qat,
    qat_modules,
    set_fake_quant,
)

SIZE = 64


def randomized_student(seed: int = 3) -> StudentDescriptor:
    """A small student whose BN layers have non-trivial running statistics."""
    torch.manual_seed(seed)
    model = StudentDescriptor("small", pretrained=False)
    for module in model.modules():
        if isinstance(module, nn.modules.batchnorm._BatchNorm):
            with torch.no_grad():
                module.running_mean.uniform_(-0.2, 0.2)
                module.running_var.uniform_(0.5, 1.5)
                module.weight.uniform_(0.8, 1.2)
                module.bias.uniform_(-0.1, 0.1)
    return model.eval()


def sample(batch: int = 2, seed: int = 5) -> torch.Tensor:
    generator = torch.Generator()
    generator.manual_seed(seed)
    return torch.randn((batch, 3, SIZE, SIZE), generator=generator)


def calibrate(model: nn.Module, steps: int = 3) -> None:
    model.train()
    with torch.no_grad():
        for step in range(steps):
            model(sample(seed=100 + step))
    model.eval()


class FoldTests(unittest.TestCase):
    def test_fold_removes_every_batch_norm_and_keeps_outputs(self):
        model = randomized_student()
        inputs = sample()
        with torch.no_grad():
            before = model(inputs)
        executed, _ = fold_batch_norms(model, torch.zeros((1, 3, SIZE, SIZE)))
        remaining = [
            name
            for name, m in model.named_modules()
            if isinstance(m, nn.modules.batchnorm._BatchNorm)
        ]
        # Only timm's classifier-head norm (never run by forward_features) is left.
        self.assertEqual(remaining, ["backbone.norm_head"])
        self.assertNotIn("backbone.norm_head", executed)
        with torch.no_grad():
            after = model(inputs)
        torch.testing.assert_close(after, before, atol=2e-5, rtol=1e-4)

    def test_folding_again_is_a_no_op_that_keeps_activation_structure(self):
        sample_input = torch.zeros((1, 3, SIZE, SIZE))
        once = randomized_student()
        _, activated_once = fold_batch_norms(once, sample_input)
        _, activated_twice = fold_batch_norms(once, sample_input)
        self.assertTrue(activated_once)
        self.assertEqual(activated_twice, activated_once)
        # QAT on an already-folded (FP32 fine-tuned) model places the same quantizers.
        fresh = randomized_student()
        prepare_qat(fresh, QatConfig(), sample_input)
        prepare_qat(once, QatConfig(), sample_input)
        self.assertEqual(len(activation_quantizers(once)), len(activation_quantizers(fresh)))


class FakeQuantTests(unittest.TestCase):
    def test_weight_fake_quant_lands_on_symmetric_per_channel_grid(self):
        weight = torch.randn((6, 4, 3, 3))
        for qmax in (127, 64):
            quantized = fake_quantize_weight(weight, qmax)
            scale = weight.reshape(6, -1).abs().amax(dim=1) / qmax
            steps = quantized.reshape(6, -1) / scale[:, None]
            torch.testing.assert_close(steps, steps.round(), atol=1e-4, rtol=0)
            self.assertLessEqual(float(steps.abs().max()), qmax + 1e-4)

    def test_activation_qparams_match_onnxruntime_rule(self):
        from onnxruntime.quantization.quant_utils import compute_scale_zp

        quantizer = ActivationFakeQuant(momentum=1.0)
        quantizer.train()
        for low, high in ((-1.5, 3.25), (0.2, 4.0), (-2.0, -0.5)):
            quantizer.observe(torch.tensor([low, high]))
            quantizer.observe(torch.tensor([low, high]))
            scale, zero_point = quantizer.qparams()
            ort_zero, ort_scale = compute_scale_zp(
                np.array(low, dtype=np.float32),
                np.array(high, dtype=np.float32),
                np.array(0, dtype=np.uint8),
                np.array(255, dtype=np.uint8),
            )
            self.assertAlmostEqual(scale, float(ort_scale), places=6)
            self.assertEqual(zero_point, int(ort_zero))

    def test_frozen_observer_stops_moving(self):
        quantizer = ActivationFakeQuant(momentum=0.5)
        quantizer.train()
        quantizer(torch.tensor([-1.0, 1.0]))
        quantizer.freeze()
        quantizer(torch.tensor([-10.0, 10.0]))
        self.assertEqual(float(quantizer.max_val), 1.0)


class PrepareTests(unittest.TestCase):
    def test_prepare_wraps_layers_and_float_path_equals_folded_model(self):
        model = randomized_student()
        inputs = sample()
        with torch.no_grad():
            reference = model(inputs)
        prepare_qat(model, QatConfig(), torch.zeros((1, 3, SIZE, SIZE)))
        wrapped = {id(m.conv) for _, m in qat_modules(model) if isinstance(m, QatConv2d)}
        float_convs = [
            name
            for name, m in model.named_modules()
            if isinstance(m, nn.Conv2d) and id(m) not in wrapped
        ]
        self.assertEqual(float_convs, ["backbone.conv_head"])  # unexecuted, left float
        self.assertTrue(any(name == "project" for name, _ in qat_modules(model)))
        calibrate(model)
        set_fake_quant(model, False)
        with torch.no_grad():
            float_output = model(inputs)
        torch.testing.assert_close(float_output, reference, atol=2e-5, rtol=1e-4)
        set_fake_quant(model, True)
        with torch.no_grad():
            quantized = model(inputs)
        self.assertTrue(torch.isfinite(quantized).all())
        torch.testing.assert_close(
            quantized.norm(dim=1), torch.ones(inputs.shape[0]), atol=1e-4, rtol=0
        )

    def test_quantizers_sit_where_onnxruntime_puts_q_nodes(self):
        model = randomized_student()
        prepare_qat(model, QatConfig(), torch.zeros((1, 3, SIZE, SIZE)))
        convs = [m for _, m in qat_modules(model) if isinstance(m, QatConv2d)]
        # A conv followed by ReLU has no output quantizer (ORT fuses the ReLU).
        self.assertTrue(any(m.output_quant is None for m in convs))
        # Residual sums are quantized once at the producer, for every consumer.
        self.assertTrue(any(isinstance(m, QuantizedOutput) for m in model.modules()))
        # Only the graph-input conv quantizes its own input.
        own = [m for m in convs if m.input_quant is not None]
        self.assertEqual(len(own), 1)
        self.assertTrue(all(input_quantizer(m) is not None for m in convs))
        self.assertIsInstance(model.pool, QatPoolInput)

    def test_bias_fake_quant_lands_on_input_times_weight_scale(self):
        quantizer = ActivationFakeQuant(momentum=1.0)
        quantizer.train()
        quantizer(torch.tensor([-1.0, 3.0]))
        weight = torch.randn((4, 2, 3, 3))
        bias = torch.randn(4)
        quantized = fake_quantize_bias(bias, weight, 64, quantizer)
        scale = quantizer.qparams()[0] * weight.reshape(4, -1).abs().amax(dim=1) / 64
        steps = quantized / scale
        torch.testing.assert_close(steps, steps.round(), atol=1e-3, rtol=0)
        self.assertIs(fake_quantize_bias(bias, weight, 64, None), bias)

    def test_gradients_reach_weights_through_fake_quant(self):
        model = randomized_student()
        prepare_qat(model, QatConfig(), torch.zeros((1, 3, SIZE, SIZE)))
        model.train()
        model(sample()).sum().backward()
        conv = next(m for m in model.modules() if isinstance(m, QatConv2d))
        self.assertIsNotNone(conv.conv.weight.grad)
        self.assertGreater(float(conv.conv.weight.grad.abs().sum()), 0.0)


class CheckpointAndExportTests(unittest.TestCase):
    def make_qat_checkpoint(self, root: Path) -> tuple[Path, nn.Module]:
        config = QatConfig(observer_freeze_step=0)
        model = randomized_student()
        prepare_qat(model, config, torch.zeros((1, 3, SIZE, SIZE)))
        calibrate(model)
        freeze_observers(model)
        checkpoint = root / "qat.pt"
        torch.save(
            {
                "model": model.state_dict(),
                "config": {
                    "backbone": "small",
                    "input_size": SIZE,
                    "output_dims": 512,
                    "qat": config.to_dict(),
                },
            },
            checkpoint,
        )
        return checkpoint, model

    def test_checkpoint_round_trip_restores_structure_and_frozen_ranges(self):
        with tempfile.TemporaryDirectory() as temporary:
            checkpoint, model = self.make_qat_checkpoint(Path(temporary))
            loaded, _ = load_checkpoint_model(checkpoint, device=torch.device("cpu"))
            self.assertTrue(observers_frozen(loaded))
            inputs = sample()
            with torch.no_grad():
                torch.testing.assert_close(loaded(inputs), model.eval()(inputs))

    def test_qdq_export_pins_trained_ranges_and_runs_int8_kernels(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            checkpoint, model = self.make_qat_checkpoint(root)
            float_onnx = root / "student.onnx"
            float_metadata = export_checkpoint(checkpoint, float_onnx, input_size=SIZE)
            self.assertTrue(float_metadata["qat_float_graph"])
            frames = []
            rng = np.random.default_rng(7)
            for index in range(12):
                path = root / f"frame-{index}.png"
                Image.fromarray(
                    rng.integers(0, 256, size=(SIZE, SIZE, 3), dtype=np.uint8)
                ).save(path)
                frames.append(path)
            self.assertEqual(
                len(match_qat_nodes(onnx.load(str(float_onnx)).graph, model)),
                len(qat_modules(model)),
            )
            qdq = root / "student.qdq.onnx"
            metadata = quantize_qdq(
                checkpoint, float_onnx, qdq, calibration_paths=frames, batch_size=4
            )
            # Every tensor ORT quantizes is simulated in training and pinned here:
            # one quantizer per Q node, none left to calibration.
            q_nodes = sum(
                node.op_type == "QuantizeLinear" for node in onnx.load(str(qdq)).graph.node
            )
            self.assertEqual(metadata["pinned_tensors"], q_nodes)
            self.assertEqual(len(activation_quantizers(model)), q_nodes)
            ops = metadata["ort_cpu_optimized_ops"]
            self.assertGreater(ops.get("QLinearConv", 0), 0, ops)
            self.assertEqual(ops.get("QLinearConv", 0), metadata["int8_layers"] - 1, ops)
            self.assertFalse((root / "student.qdq.pre.onnx").exists())
            # Pinned ranges make ORT reproduce the simulated grid closely.
            self.assertGreater(metadata["cosine_vs_torch_fake_quant"]["mean"], 0.98)

            # A layer quantize_static leaves float must fail the export, not ship.
            graph = onnx.load(str(qdq)).graph
            layers = list(match_qat_nodes(onnx.load(str(float_onnx)).graph, model))
            with self.assertRaisesRegex(ValueError, "layers float"):
                verify_qdq_coverage(graph, [*layers, "missing-node"], [], ops)
            with self.assertRaisesRegex(ValueError, "not applied"):
                verify_qdq_coverage(graph, layers, ["never-quantized"], ops)

    def test_observer_export_refuses_moving_observers(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            model = randomized_student()
            prepare_qat(model, QatConfig(), torch.zeros((1, 3, SIZE, SIZE)))
            calibrate(model)  # initialized, but never frozen
            checkpoint = root / "moving.pt"
            torch.save(
                {
                    "model": model.state_dict(),
                    "config": {
                        "backbone": "small",
                        "input_size": SIZE,
                        "output_dims": 512,
                        "qat": QatConfig().to_dict(),
                    },
                },
                checkpoint,
            )
            float_onnx = root / "moving.onnx"
            export_checkpoint(checkpoint, float_onnx, input_size=SIZE)
            with self.assertRaisesRegex(ValueError, "not frozen"):
                observer_overrides(onnx.load(str(float_onnx)).graph, model)

    def test_report_paths_are_reduced_to_names_on_either_os(self):
        self.assertEqual(_path_names("/home/someone/data/pilot.jsonl"), "pilot.jsonl")
        self.assertEqual(_path_names("D:/runs/qat/checkpoint.pt"), "checkpoint.pt")
        self.assertEqual(_path_names("D:\\runs\\qat\\checkpoint.pt"), "checkpoint.pt")
        self.assertEqual(_path_names({"weight_range": "reduce"}), {"weight_range": "reduce"})

    def test_import_onnx_recovers_an_equivalent_fp32_checkpoint(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = randomized_student()
            checkpoint = root / "source.pt"
            torch.save(
                {
                    "model": source.state_dict(),
                    "config": {"backbone": "small", "input_size": SIZE, "output_dims": 512},
                },
                checkpoint,
            )
            onnx_path = root / "source.onnx"
            export_checkpoint(checkpoint, onnx_path, input_size=SIZE)
            imported, input_size = import_onnx(onnx_path, "small")
            self.assertEqual(input_size, SIZE)
            self.assertGreater(parity(imported, onnx_path, SIZE)["cosine_min"], 0.9999)
            inputs = sample()
            with torch.no_grad():
                torch.testing.assert_close(imported(inputs), source(inputs), atol=1e-4, rtol=1e-3)
                # Its identity BatchNorms would renormalize the folded weights in
                # train mode; fine-tuning folds them first, which keeps the output.
                fold_batch_norms(imported, torch.zeros((1, 3, SIZE, SIZE)))
                torch.testing.assert_close(
                    imported.train()(inputs), source.eval()(inputs), atol=1e-4, rtol=1e-3
                )


if __name__ == "__main__":
    unittest.main()
