#!/usr/bin/env python3
"""Export a trained student with the precise-scan ONNX input/output names."""

from __future__ import annotations

import argparse
import inspect
import json
from pathlib import Path, PurePosixPath, PureWindowsPath

import numpy as np
import onnx
import torch

from common import EMBEDDING_DIMS, OnnxRunner, batch_images, chunks, read_manifest, sha256
from model import load_checkpoint_model
from qat import (
    QatConv2d,
    QatPoolInput,
    input_quantizer,
    is_qat_model,
    observers_frozen,
    qat_modules,
    set_fake_quant,
)

# Consumers that ORT's QDQ quantizer folds into the producer's output Q/DQ; a
# conv output feeding one of them takes the activation's range, not ours.
FOLDED_ACTIVATIONS = {"Relu", "Clip", "HardSigmoid", "HardSwish", "Sigmoid", "LeakyRelu"}


def _path_names(value):
    """Reduce absolute paths (str or Path) inside a JSON-like value to their last component."""
    if isinstance(value, dict):
        return {key: _path_names(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_path_names(item) for item in value]
    # Both path flavours: a checkpoint trained on Linux may be exported on Windows.
    if isinstance(value, Path) or (
        isinstance(value, str)
        and (
            PurePosixPath(value).is_absolute()
            or PureWindowsPath(value).is_absolute()
            or "\\" in value
        )
    ):
        return PurePosixPath(str(value).replace("\\", "/")).name
    return value


def export_checkpoint(
    checkpoint: Path,
    destination: Path,
    *,
    input_size: int | None = None,
    opset: int = 20,
) -> dict:
    device = torch.device("cpu")
    model, payload = load_checkpoint_model(checkpoint, device=device)
    checkpoint_config = payload.get("config", {})
    qat_checkpoint = is_qat_model(model)
    # A QAT checkpoint exports its BN-folded float graph; quantize_qdq() then
    # inserts Q/DQ with the trained ranges.
    set_fake_quant(model, False)
    input_size = int(input_size or checkpoint_config.get("input_size", 224))
    sample = torch.zeros((1, 3, input_size, input_size), dtype=torch.float32)
    with torch.inference_mode():
        reference = model(sample).numpy()
    if reference.shape != (1, EMBEDDING_DIMS):
        raise ValueError(f"student produced {reference.shape}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    export_kwargs = {}
    if "dynamo" in inspect.signature(torch.onnx.export).parameters:
        export_kwargs["dynamo"] = False
    torch.onnx.export(
        model,
        sample,
        str(destination),
        input_names=["input"],
        output_names=["output"],
        dynamic_axes={"input": {0: "batch"}, "output": {0: "batch"}},
        opset_version=opset,
        do_constant_folding=True,
        **export_kwargs,
    )
    graph = onnx.load(str(destination))
    output_dims = graph.graph.output[0].type.tensor_type.shape.dim
    if len(output_dims) != 2 or output_dims[0].dim_param != "batch":
        raise ValueError("ONNX output batch axis is not dynamic")
    output_dims[1].ClearField("dim_param")
    output_dims[1].dim_value = EMBEDDING_DIMS
    onnx.save_model(graph, str(destination))
    onnx.checker.check_model(graph)
    if graph.graph.input[0].name != "input" or graph.graph.output[0].name != "output":
        raise ValueError("ONNX names are not input/output")
    runner = OnnxRunner(destination, "cpu")
    actual = runner.run(sample.numpy())
    if actual.shape != (1, EMBEDDING_DIMS):
        raise ValueError(f"exported model produced {actual.shape}")
    max_abs_error = float(np.max(np.abs(actual - reference)))
    if max_abs_error > 1e-3:
        raise ValueError(f"PyTorch/ONNX parity failed: max abs error {max_abs_error}")
    norm = float(np.linalg.norm(actual, axis=1).mean())
    if abs(norm - 1.0) > 1e-4:
        raise ValueError(f"ONNX output is not L2 normalized: norm={norm}")
    metadata = {
        "model_sha256": sha256(destination),
        "model_bytes": destination.stat().st_size,
        # File names only: the report may be committed next to the model, and local paths must not leak.
        "checkpoint": _path_names(checkpoint),
        "checkpoint_config": _path_names(checkpoint_config),
        "input_name": "input",
        "input_shape": ["batch", 3, input_size, input_size],
        "output_name": "output",
        "output_shape": ["batch", EMBEDDING_DIMS],
        "opset": opset,
        "torch_onnx_max_abs_error": max_abs_error,
        "onnx_output_norm_mean": norm,
        "qat_float_graph": qat_checkpoint,
    }
    destination.with_suffix(destination.suffix + ".json").write_text(
        json.dumps(metadata, indent=2), encoding="utf-8"
    )
    return metadata


def _module_weight(module) -> np.ndarray:
    layer = module.conv if isinstance(module, QatConv2d) else module.linear
    return layer.weight.detach().cpu().numpy()


def match_qat_nodes(graph: onnx.GraphProto, model: torch.nn.Module) -> dict[str, object]:
    """ONNX Conv/Gemm/MatMul node name -> the QAT wrapper whose weight it holds.

    Matched by weight values (the float graph carries the folded weights
    verbatim), so it survives node renaming and reordering by ORT pre-processing.
    Every wrapper must match exactly one node.
    """
    initializers = {
        item.name: onnx.numpy_helper.to_array(item) for item in graph.initializer
    }
    modules = [module for _, module in qat_modules(model)]
    weights = [_module_weight(module) for module in modules]
    matched: dict[str, object] = {}
    used: set[int] = set()
    for node in graph.node:
        if node.op_type not in ("Conv", "Gemm", "MatMul"):
            continue
        tensor = next(
            (initializers[name] for name in node.input[1:2] if name in initializers),
            None,
        )
        if tensor is None:
            continue
        for index, weight in enumerate(weights):
            if index in used:
                continue
            for candidate in (tensor, tensor.T if tensor.ndim == 2 else None):
                if (
                    candidate is not None
                    and candidate.shape == weight.shape
                    and np.allclose(candidate, weight, rtol=0.0, atol=1e-6)
                ):
                    matched[node.name] = modules[index]
                    used.add(index)
                    break
            if node.name in matched:
                break
    if len(used) != len(modules):
        raise ValueError(
            f"matched {len(used)} of {len(modules)} QAT layers to ONNX nodes; "
            "the float graph does not carry the trained weights verbatim"
        )
    return matched


def observer_overrides(graph: onnx.GraphProto, model: torch.nn.Module) -> dict[str, list]:
    """ORT TensorQuantOverrides that pin activations to the trained QAT ranges."""
    if not observers_frozen(model):
        # Moving observers hold only the last batches' range, not the one the
        # weights were trained against.
        raise ValueError(
            "QAT observers are not frozen yet; train past --qat-observer-freeze-step "
            "or export with --range-source calibration"
        )
    consumers: dict[str, list[str]] = {}
    for node in graph.node:
        for name in node.input:
            consumers.setdefault(name, []).append(node.op_type)
    overrides: dict[str, list] = {}

    def pin(name: str, quantizer) -> None:
        low, high = float(quantizer.min_val), float(quantizer.max_val)
        entry = {"rmin": np.float32(min(low, 0.0)), "rmax": np.float32(max(high, 0.0))}
        previous = overrides.get(name)
        # A tensor feeding several layers (a residual sum) keeps the widest range.
        if previous is not None:
            entry["rmin"] = min(entry["rmin"], previous[0]["rmin"])
            entry["rmax"] = max(entry["rmax"], previous[0]["rmax"])
        overrides[name] = [entry]

    nodes = {node.name: node for node in graph.node}
    for node_name, module in match_qat_nodes(graph, model).items():
        node = nodes[node_name]
        output_quant = getattr(module, "output_quant", None)
        source = input_quantizer(module)
        quantizers = [q for q in (source, output_quant) if q is not None]
        if source is None or any(not quantizer.is_initialized for quantizer in quantizers):
            raise ValueError(f"QAT observer for {node_name} never saw data")
        # The input range is the consumer's own quantizer or its producer's.
        pin(node.input[0], source)
        output = node.output[0]
        if output_quant is not None and not FOLDED_ACTIVATIONS.intersection(
            consumers.get(output, [])
        ):
            pin(output, output_quant)
    pool = getattr(model, "pool", None)
    if isinstance(pool, QatPoolInput):
        # GeM's clamp_min exports as the Clip feeding Pow; ORT quantizes its output.
        clips = [
            node.output[0]
            for node in graph.node
            if node.op_type == "Clip" and "Pow" in consumers.get(node.output[0], [])
        ]
        if len(clips) != 1:
            raise ValueError(f"expected one GeM Clip->Pow in the graph, found {len(clips)}")
        if not pool.input_quant.is_initialized:
            raise ValueError("QAT pool-input observer never saw data")
        pin(clips[0], pool.input_quant)
    return overrides


class _CalibrationReader:
    def __init__(self, paths: list[Path], input_size: int, batch_size: int):
        self._batches = iter(chunks(paths, batch_size))
        self._input_size = input_size

    def get_next(self):
        batch = next(self._batches, None)
        if batch is None:
            return None
        return {"input": batch_images(batch, self._input_size)}


def _cosine_distribution(left: np.ndarray, right: np.ndarray) -> dict[str, float]:
    values = (left * right).sum(axis=1) / (
        np.linalg.norm(left, axis=1) * np.linalg.norm(right, axis=1)
    )
    return {
        "count": int(values.size),
        "min": float(values.min()),
        "p1": float(np.quantile(values, 0.01)),
        "mean": float(values.mean()),
    }


def _optimized_op_counts(path: Path, work_dir: Path) -> dict[str, int]:
    import onnxruntime as ort

    optimized = work_dir / (path.stem + ".ort-optimized.onnx")
    try:
        options = ort.SessionOptions()
        options.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
        options.optimized_model_filepath = str(optimized)
        ort.InferenceSession(
            str(path), sess_options=options, providers=["CPUExecutionProvider"]
        )
        counts: dict[str, int] = {}
        for node in onnx.load(str(optimized)).graph.node:
            counts[node.op_type] = counts.get(node.op_type, 0) + 1
    finally:
        optimized.unlink(missing_ok=True)
    return dict(sorted(counts.items()))


def verify_qdq_coverage(
    qdq: onnx.GraphProto,
    layer_nodes: list[str],
    pinned: list[str],
    optimized_ops: dict[str, int],
) -> None:
    """Fail unless the QDQ model is the all-INT8 graph training simulated.

    quantize_static succeeds even when it leaves a layer float (unsupported
    pattern, missing shape), which would ship a model unlike the trained one.
    """
    producers = {output: node.op_type for node in qdq.node for output in node.output}
    nodes = {node.name: node for node in qdq.node}
    float_layers = [
        name
        for name in layer_nodes
        if name not in nodes
        or any(producers.get(value) != "DequantizeLinear" for value in nodes[name].input[:2])
    ]
    if float_layers:
        raise ValueError(f"QDQ model left {len(float_layers)} layers float: {float_layers[:5]}")
    quantized = {node.input[0] for node in qdq.node if node.op_type == "QuantizeLinear"}
    unpinned = [name for name in pinned if name not in quantized]
    if unpinned:
        raise ValueError(f"trained ranges not applied to {len(unpinned)} tensors: {unpinned[:5]}")
    convs = sum(1 for name in layer_nodes if nodes[name].op_type == "Conv")
    float_convs = optimized_ops.get("Conv", 0) + optimized_ops.get("FusedConv", 0)
    if optimized_ops.get("QLinearConv", 0) != convs or float_convs:
        raise ValueError(
            f"ORT CPU runs {optimized_ops.get('QLinearConv', 0)} of {convs} convs as "
            f"QLinearConv ({float_convs} float)"
        )


def quantize_qdq(
    checkpoint: Path,
    float_model: Path,
    destination: Path,
    *,
    calibration_paths: list[Path],
    range_source: str = "observers",
    calibrate_method: str = "percentile",
    batch_size: int = 16,
) -> dict:
    """Write an ORT QDQ model (U8 activations, S8 per-channel weights).

    `range_source="observers"` pins every QAT-simulated activation to its trained
    range and calibrates only the remaining tensors; `"calibration"` is the PTQ
    baseline on the same weights, for comparison.
    """
    from onnxruntime.quantization import (
        CalibrationMethod,
        QuantFormat,
        QuantType,
        quantize_static,
    )
    from onnxruntime.quantization.shape_inference import quant_pre_process

    if not calibration_paths:
        raise ValueError("QDQ export needs calibration frames")
    model, payload = load_checkpoint_model(checkpoint, device=torch.device("cpu"))
    config = payload.get("config", {})
    qat_config = config.get("qat")
    if not qat_config:
        raise ValueError("QDQ export expects a QAT checkpoint (train.py --qat)")
    if range_source not in ("observers", "calibration"):
        raise ValueError(f"unknown range source: {range_source}")
    # The float graph's own input size (export.py --input-size may override the
    # checkpoint's), so calibration frames always fit the model being quantized.
    input_dims = onnx.load(str(float_model)).graph.input[0].type.tensor_type.shape.dim
    input_size = int(input_dims[2].dim_value or config.get("input_size", 224))
    destination.parent.mkdir(parents=True, exist_ok=True)
    preprocessed = destination.with_name(destination.stem + ".pre.onnx")
    try:
        # ORT's symbolic shape inference cannot follow the F.normalize Expand node;
        # ONNX shape inference covers this static-rank CNN.
        quant_pre_process(str(float_model), str(preprocessed), skip_symbolic_shape=True)
        graph = onnx.load(str(preprocessed)).graph
        layer_nodes = list(match_qat_nodes(graph, model))
        extra_options = {"WeightSymmetric": True, "ActivationSymmetric": False}
        if range_source == "observers":
            extra_options["TensorQuantOverrides"] = observer_overrides(graph, model)
        methods = {
            "percentile": CalibrationMethod.Percentile,
            "minmax": CalibrationMethod.MinMax,
            "entropy": CalibrationMethod.Entropy,
        }
        quantize_static(
            str(preprocessed),
            str(destination),
            # One frame per call: ORT's histogram collectors stack per-call arrays and
            # fail on a short final batch.
            _CalibrationReader(calibration_paths, input_size, 1),
            quant_format=QuantFormat.QDQ,
            per_channel=True,
            reduce_range=qat_config.get("weight_range") == "reduce",
            activation_type=QuantType.QUInt8,
            weight_type=QuantType.QInt8,
            calibrate_method=methods[calibrate_method],
            extra_options=extra_options,
        )
    finally:
        preprocessed.unlink(missing_ok=True)
    pinned = list(extra_options.get("TensorQuantOverrides", {}))
    optimized_ops = _optimized_op_counts(destination, destination.parent)
    verify_qdq_coverage(onnx.load(str(destination)).graph, layer_nodes, pinned, optimized_ops)

    sample_paths = calibration_paths[: min(len(calibration_paths), 256)]
    images = batch_images(sample_paths, input_size)
    runner = OnnxRunner(destination, "cpu")
    quantized, fake_quant, float_output = [], [], []
    with torch.inference_mode():
        for batch in chunks(images, batch_size):  # bounded memory for every pass
            quantized.append(runner.run(batch))
            tensor = torch.from_numpy(batch)
            set_fake_quant(model, True)
            fake_quant.append(model(tensor).numpy())
            set_fake_quant(model, False)
            float_output.append(model(tensor).numpy())
    quantized = np.concatenate(quantized)
    fake_quant = np.concatenate(fake_quant)
    float_output = np.concatenate(float_output)
    metadata = {
        "model_sha256": sha256(destination),
        "model_bytes": destination.stat().st_size,
        "checkpoint": _path_names(checkpoint),
        "range_source": range_source,
        "calibrate_method": calibrate_method,
        "calibration_frames": len(calibration_paths),
        "pinned_tensors": len(pinned),
        "int8_layers": len(layer_nodes),
        "qat": qat_config,
        # On calibration frames: a sanity check of the export, not the A2 gate
        # (compare_models.py on held-out frames against the product model).
        "cosine_vs_torch_fake_quant": _cosine_distribution(quantized, fake_quant),
        "cosine_vs_torch_float": _cosine_distribution(quantized, float_output),
        "ort_cpu_optimized_ops": optimized_ops,
    }
    destination.with_suffix(destination.suffix + ".json").write_text(
        json.dumps(metadata, indent=2), encoding="utf-8"
    )
    return metadata


def calibration_frames(args: argparse.Namespace) -> list[Path]:
    if args.calibration_manifest:
        paths = [entry.path for entry in read_manifest(args.calibration_manifest)]
    else:
        paths = sorted(
            path
            for path in args.calibration_dir.rglob("*")
            if path.suffix.lower() in (".png", ".jpg", ".jpeg")
        )
    if args.calibration_count and len(paths) > args.calibration_count:
        step = len(paths) / args.calibration_count
        paths = [paths[int(index * step)] for index in range(args.calibration_count)]
    return paths


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--checkpoint", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--input-size", type=int)
    parser.add_argument("--opset", type=int, default=20)
    parser.add_argument(
        "--qdq-output",
        type=Path,
        help="For a QAT checkpoint: also write an ORT QDQ INT8 model here.",
    )
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--calibration-manifest", type=Path)
    source.add_argument("--calibration-dir", type=Path)
    parser.add_argument("--calibration-count", type=int, default=512)
    parser.add_argument(
        "--range-source", choices=("observers", "calibration"), default="observers"
    )
    parser.add_argument(
        "--calibrate-method",
        choices=("percentile", "minmax", "entropy"),
        default="percentile",
    )
    args = parser.parse_args()
    if args.qdq_output and not (args.calibration_manifest or args.calibration_dir):
        parser.error("--qdq-output needs --calibration-manifest or --calibration-dir")
    metadata = export_checkpoint(
        args.checkpoint,
        args.output,
        input_size=args.input_size,
        opset=args.opset,
    )
    result = {"event": "complete", **metadata}
    if args.qdq_output:
        result["qdq"] = quantize_qdq(
            args.checkpoint,
            args.output,
            args.qdq_output,
            calibration_paths=calibration_frames(args),
            range_source=args.range_source,
            calibrate_method=args.calibrate_method,
        )
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
