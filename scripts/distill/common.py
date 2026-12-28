"""Shared manifest, preprocessing, ONNX Runtime, and determinism helpers."""

from __future__ import annotations

import hashlib
import json
import random
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, Sequence

import numpy as np
from PIL import Image


TEACHER_SIZE = 320
EMBEDDING_DIMS = 512
IMAGENET_MEAN = np.asarray([0.485, 0.456, 0.406], dtype=np.float32)
IMAGENET_STD = np.asarray([0.229, 0.224, 0.225], dtype=np.float32)
PREPROCESS_VERSION = "product-rgb24-square-imagenet-f32-v1"


@dataclass(frozen=True)
class ManifestEntry:
    index: int
    cache_index: int
    identifier: str
    path: Path
    shot: str
    time_sec: float
    metadata: dict


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(8 * 1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest().upper()


def read_jsonl(path: Path) -> list[dict]:
    rows = []
    for line_number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        if not line.strip():
            continue
        row = json.loads(line)
        if not isinstance(row, dict):
            raise ValueError(f"{path}:{line_number}: expected a JSON object")
        rows.append(row)
    if not rows:
        raise ValueError(f"{path}: manifest is empty")
    return rows


def read_manifest(path: Path, *, training_only: bool = False) -> list[ManifestEntry]:
    path = path.resolve()
    entries: list[ManifestEntry] = []
    identifiers: set[str] = set()
    for cache_index, row in enumerate(read_jsonl(path)):
        # bool("false") is True: a hand-edited string must not let an excluded row into training.
        inclusion = row.get("training_inclusion", True)
        if training_only and not isinstance(inclusion, bool):
            raise ValueError(
                f"{path}: row {cache_index} training_inclusion must be true or false, "
                f"got {inclusion!r}"
            )
        if training_only and not inclusion:
            continue
        raw = row.get("path")
        if not isinstance(raw, str) or not raw:
            raise ValueError(f"{path}: row {cache_index} has no path")
        image_path = Path(raw)
        if not image_path.is_absolute():
            image_path = path.parent / image_path
        image_path = image_path.resolve()
        if not image_path.is_file():
            raise FileNotFoundError(f"manifest row {cache_index}: {image_path}")
        identifier = str(row.get("id", image_path.stem))
        if identifier in identifiers:
            raise ValueError(f"duplicate manifest id: {identifier}")
        identifiers.add(identifier)
        entries.append(
            ManifestEntry(
                index=len(entries),
                cache_index=cache_index,
                identifier=identifier,
                path=image_path,
                shot=str(row.get("shot", row.get("video_id", image_path.stem))),
                time_sec=float(row.get("time_sec", row.get("second", cache_index))),
                metadata=row,
            )
        )
    return entries


def normalize_rgb(rgb: np.ndarray) -> np.ndarray:
    if rgb.ndim != 3 or rgb.shape[2] != 3 or rgb.dtype != np.uint8:
        raise ValueError(f"expected uint8 HWC RGB, got {rgb.dtype} {rgb.shape}")
    values = rgb.astype(np.float32)
    scale = np.float32(1.0) / (np.float32(255.0) * IMAGENET_STD)
    offset = -IMAGENET_MEAN / IMAGENET_STD
    return np.ascontiguousarray((values * scale + offset).transpose(2, 0, 1))


def load_preprocessed(path: Path, size: int) -> np.ndarray:
    with Image.open(path) as image:
        rgb = image.convert("RGB").resize((size, size), Image.Resampling.BILINEAR)
        return normalize_rgb(np.asarray(rgb, dtype=np.uint8))


def batch_images(paths: Sequence[Path], size: int) -> np.ndarray:
    return np.stack([load_preprocessed(path, size) for path in paths]).astype(
        np.float32, copy=False
    )


def normalize_rows(values: np.ndarray) -> np.ndarray:
    norms = np.linalg.norm(values, axis=1, keepdims=True)
    return np.divide(
        values,
        norms,
        out=np.zeros_like(values, dtype=np.float32),
        where=norms > np.finfo(np.float32).eps,
    ).astype(np.float32, copy=False)


def seed_everything(seed: int) -> np.random.Generator:
    import torch

    random.seed(seed)
    np.random.seed(seed)
    torch.manual_seed(seed)
    if torch.cuda.is_available():
        torch.cuda.manual_seed_all(seed)
    if hasattr(torch.backends, "cudnn"):
        torch.backends.cudnn.benchmark = False
        torch.backends.cudnn.deterministic = True
    return np.random.default_rng(seed)


def requested_provider(device: str) -> tuple[list[str], str]:
    import onnxruntime as ort

    available = ort.get_available_providers()
    required = {
        "cpu": "CPUExecutionProvider",
        "cuda": "CUDAExecutionProvider",
        "directml": "DmlExecutionProvider",
    }
    if device == "auto":
        for candidate in ("cuda", "directml", "cpu"):
            provider = required[candidate]
            if provider in available:
                return [provider, required["cpu"]] if provider != required["cpu"] else [provider], provider
        raise RuntimeError(f"no supported ONNX Runtime provider in {available}")
    provider = required.get(device)
    if provider is None:
        raise ValueError(f"unsupported device: {device}")
    if provider not in available:
        raise RuntimeError(
            f"{provider} is unavailable; installed providers are {available}. "
            "Use the matching requirements-{device}.txt environment."
        )
    return [provider, required["cpu"]] if provider != required["cpu"] else [provider], provider


class OnnxRunner:
    def __init__(self, path: Path, device: str = "cpu", intra_threads: int = 2):
        import onnxruntime as ort

        providers, selected = requested_provider(device)
        if selected == "CUDAExecutionProvider" and hasattr(ort, "preload_dlls"):
            # Load the CUDA/cuDNN DLLs that ship with the CUDA torch wheel, so the
            # training PC needs no separate CUDA toolkit install.
            import torch  # noqa: F401

            ort.preload_dlls()
        options = ort.SessionOptions()
        options.intra_op_num_threads = max(1, intra_threads)
        options.inter_op_num_threads = 1
        options.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
        self.session = ort.InferenceSession(
            str(path), sess_options=options, providers=providers
        )
        if selected not in self.session.get_providers():
            # ORT drops a provider whose DLLs fail to load and runs on CPU without
            # an error; an explicit device must fail instead.
            raise RuntimeError(
                f"{selected} failed to initialize; session providers are "
                f"{self.session.get_providers()}"
            )
        inputs = self.session.get_inputs()
        outputs = self.session.get_outputs()
        if len(inputs) != 1 or len(outputs) != 1:
            raise ValueError("expected one ONNX input and one output")
        self.input_name = inputs[0].name
        self.output_name = outputs[0].name
        self.input_shape = tuple(inputs[0].shape)
        self.output_shape = tuple(outputs[0].shape)
        self.provider = selected

    def run(self, batch: np.ndarray) -> np.ndarray:
        output = self.session.run(
            [self.output_name],
            {self.input_name: np.ascontiguousarray(batch, dtype=np.float32)},
        )[0]
        return np.asarray(output, dtype=np.float32)


def chunks(values: Sequence, size: int) -> Iterable[Sequence]:
    for start in range(0, len(values), size):
        yield values[start : start + size]
