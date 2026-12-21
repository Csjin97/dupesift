#!/usr/bin/env python3
"""Rebuild an FP32 training checkpoint from a shipped student ONNX model.

QAT and hard-negative fine-tuning start from `--init-checkpoint`. If the
PyTorch checkpoint of the shipped student is unavailable, this recovers one
from the ONNX file: the TorchScript exporter folded every BatchNorm into its
convolution, so each conv receives the folded weight and its BatchNorm becomes
an identity transform carrying the folded bias (running_mean 0,
running_var 1 - eps, weight 1, bias b). The checkpoint is verified against the
ONNX model before it is written.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import numpy as np
import onnx
from onnx import numpy_helper
import torch
from torch import nn

from common import EMBEDDING_DIMS, OnnxRunner, sha256
from model import StudentDescriptor
from qat import trace_layers


def executed_layers(model: nn.Module, sample: torch.Tensor) -> list[tuple[str, nn.Module]]:
    """Conv2d/Linear modules in forward execution order."""
    names = {module: name for name, module in model.named_modules()}
    order: list[tuple[str, nn.Module]] = []
    handles = [
        module.register_forward_hook(lambda m, _i, _o: order.append((names[m], m)))
        for module in model.modules()
        if isinstance(module, (nn.Conv2d, nn.Linear))
    ]
    try:
        with torch.no_grad():
            model.eval()(sample)
    finally:
        for handle in handles:
            handle.remove()
    return order


def onnx_layers(graph: onnx.GraphProto) -> list[tuple[str, np.ndarray, np.ndarray | None]]:
    initializers = {item.name: numpy_helper.to_array(item) for item in graph.initializer}
    layers = []
    for node in graph.node:
        if node.op_type not in ("Conv", "Gemm"):
            continue
        weight = initializers.get(node.input[1])
        if weight is None:
            raise ValueError(f"{node.name}: weight is not an initializer")
        bias = initializers.get(node.input[2]) if len(node.input) > 2 else None
        if node.op_type == "Gemm":
            attributes = {item.name: onnx.helper.get_attribute_value(item) for item in node.attribute}
            if attributes.get("alpha", 1.0) != 1.0 or attributes.get("beta", 1.0) != 1.0:
                raise ValueError(f"{node.name}: unsupported Gemm alpha/beta")
            if not attributes.get("transB", 0):
                weight = weight.T
        layers.append((node.op_type, weight, bias))
    return layers


@torch.no_grad()
def import_onnx(path: Path, backbone: str) -> tuple[StudentDescriptor, int]:
    runner = OnnxRunner(path, "cpu")
    input_size = int(runner.input_shape[2])
    model = StudentDescriptor(backbone, pretrained=False).eval()
    sample = torch.zeros((1, 3, input_size, input_size))
    pairs, _ = trace_layers(model, sample)
    bn_of = {conv: bn for conv, bn in pairs}
    layers = executed_layers(model, sample)
    sources = onnx_layers(onnx.load(str(path)).graph)
    if len(layers) != len(sources):
        raise ValueError(
            f"{backbone} runs {len(layers)} conv/linear layers but the ONNX has {len(sources)}"
        )
    for (name, module), (op_type, weight, bias) in zip(layers, sources):
        expected = "Gemm" if isinstance(module, nn.Linear) else "Conv"
        if op_type != expected or tuple(module.weight.shape) != weight.shape:
            raise ValueError(
                f"{name}: ONNX {op_type} {weight.shape} does not fit "
                f"{expected} {tuple(module.weight.shape)}"
            )
        module.weight.copy_(torch.from_numpy(weight))
        bias_tensor = (
            torch.from_numpy(bias)
            if bias is not None
            else torch.zeros(weight.shape[0], dtype=module.weight.dtype)
        )
        if name in bn_of:
            if module.bias is not None:
                module.bias.zero_()
            bn = model.get_submodule(bn_of[name])
            bn.running_mean.zero_()
            bn.running_var.fill_(1.0 - bn.eps)
            bn.weight.fill_(1.0)
            bn.bias.copy_(bias_tensor)
        elif module.bias is not None:
            module.bias.copy_(bias_tensor)
        elif bool(bias_tensor.abs().max() > 0):
            raise ValueError(f"{name}: ONNX has a bias but the layer has none")
    return model, input_size


@torch.no_grad()
def parity(model: nn.Module, path: Path, input_size: int, seed: int = 20261215) -> dict:
    generator = torch.Generator()
    generator.manual_seed(seed)
    sample = torch.randn((8, 3, input_size, input_size), generator=generator)
    expected = OnnxRunner(path, "cpu").run(sample.numpy())
    actual = model.eval()(sample).numpy()
    cosine = (expected * actual).sum(axis=1) / (
        np.linalg.norm(expected, axis=1) * np.linalg.norm(actual, axis=1)
    )
    return {
        "frames": int(cosine.size),
        "cosine_min": float(cosine.min()),
        "max_abs_error": float(np.abs(expected - actual).max()),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--onnx", type=Path, required=True)
    parser.add_argument("--backbone", choices=("small", "medium"), required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--min-cosine", type=float, default=0.9999)
    args = parser.parse_args()
    model, input_size = import_onnx(args.onnx, args.backbone)
    report = parity(model, args.onnx, input_size)
    if report["cosine_min"] < args.min_cosine:
        raise SystemExit(f"ONNX/PyTorch parity failed: {report}")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    torch.save(
        {
            "format_version": 1,
            "model": model.state_dict(),
            "config": {
                "backbone": args.backbone,
                "input_size": input_size,
                "output_dims": EMBEDDING_DIMS,
                # File name only: checkpoints may be shared; local paths must not leak.
                "imported_from_onnx": args.onnx.name,
                "imported_onnx_sha256": sha256(args.onnx),
            },
        },
        args.output,
    )
    print(json.dumps({"event": "complete", "input_size": input_size, **report}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
