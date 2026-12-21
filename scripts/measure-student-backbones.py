#!/usr/bin/env python3
"""Measure ImageNet-pretrained, undistilled student backbones for precise scan.

Pinned tooling:
  torch==2.15.0
  torchvision==0.29.2
  timm==1.0.22
  onnx==1.19.1
  huggingface_hub==2.4.0

The generated descriptors are not RDCD: the GeM projection is intentionally untrained and is only a
lower bound. Latency uses the product's vendored ONNX Runtime 1.28.3 C API.
"""

from __future__ import annotations

import argparse
import ctypes
import hashlib
from importlib.metadata import version
import json
import os
from pathlib import Path
import platform
import sqlite3
import statistics
import subprocess
import sys
import time

import numpy as np
import onnx
from huggingface_hub import hf_hub_download
import timm
import torch
from torch import nn
import torch.nn.functional as F


PINNED_TOOLS = {
    "torch": "2.15.0+cpu",
    "torchvision": "0.29.2+cpu",
    "timm": "1.0.22",
    "onnx": "1.19.1",
    "huggingface-hub": "2.4.0",
}
BACKBONES = (
    "efficientnet_b0",
    "mobilenetv4_conv_small",
    "mobilenetv4_conv_medium",
    "repvit_m0_9",
    "repvit_m1_1",
)
INPUT_SIZES = (224, 256, 288)
SSCD_SIZE = 320
OUTPUT_DIMS = (128, 256)
SSCD_DIMS = 512
IMAGENET_MEAN = np.array([0.485, 0.456, 0.406], dtype=np.float32)
IMAGENET_STD = np.array([0.229, 0.224, 0.225], dtype=np.float32)
RESET_COLOR_TAGS = "setparams=color_primaries=unknown:color_trc=unknown"
ORT_API_VERSION = 28
ONNX_FLOAT = 1
ORT_SEQUENTIAL = 0
ORT_ENABLE_ALL = 99
VIDEO_SUFFIXES = {".mp4", ".m4v", ".mkv", ".avi", ".mov", ".webm"}


class OrtStatusError(RuntimeError):
    pass


class NativeOrt:
    def __init__(self, dll_path: Path):
        self.dll = ctypes.WinDLL(str(dll_path))
        self.dll.OrtGetApiBase.restype = ctypes.c_void_p
        base = self.dll.OrtGetApiBase()
        if not base:
            raise OrtStatusError("OrtGetApiBase returned null")
        pointers = ctypes.cast(base, ctypes.POINTER(ctypes.c_void_p))
        get_api = ctypes.CFUNCTYPE(ctypes.c_void_p, ctypes.c_uint)(pointers[0])
        get_version = ctypes.CFUNCTYPE(ctypes.c_char_p)(pointers[1])
        self.version = get_version().decode()
        if self.version != "1.28.3":
            raise OrtStatusError(f"expected vendored ORT 1.28.3, got {self.version}")
        api = get_api(ORT_API_VERSION)
        if not api:
            raise OrtStatusError(f"ORT {self.version} does not expose C API {ORT_API_VERSION}")
        self.ptrs = ctypes.cast(api, ctypes.POINTER(ctypes.c_void_p))

    def fn(self, index: int, restype, *argtypes):
        return ctypes.WINFUNCTYPE(restype, *argtypes)(self.ptrs[index])

    def status_message(self, status: int) -> str:
        raw = self.fn(2, ctypes.c_char_p, ctypes.c_void_p)(status)
        return raw.decode(errors="replace") if raw else "unknown ORT error"

    def check(self, status: int) -> None:
        if status:
            message = self.status_message(status)
            self.fn(93, None, ctypes.c_void_p)(status)
            raise OrtStatusError(message)


class NativeSession:
    def __init__(
        self,
        native: NativeOrt,
        model_path: Path,
        input_size: int,
        output_dims: int,
        intra_threads: int,
    ):
        self.ort = native
        self.input_size = input_size
        self.output_dims = output_dims
        env = ctypes.c_void_p()
        native.check(native.fn(3, ctypes.c_void_p, ctypes.c_int, ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p))(
            3, b"dupesift-student-bench", ctypes.byref(env)
        ))
        self.env = env
        options = ctypes.c_void_p()
        native.check(native.fn(10, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p))(ctypes.byref(options)))
        self.options = options
        native.check(native.fn(23, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int)(options, ORT_ENABLE_ALL))
        native.check(native.fn(24, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int)(options, intra_threads))
        native.check(native.fn(25, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int)(options, 1))
        native.check(native.fn(13, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int)(options, ORT_SEQUENTIAL))
        session = ctypes.c_void_p()
        native.check(native.fn(
            7, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_void_p,
            ctypes.POINTER(ctypes.c_void_p),
        )(env, str(model_path), options, ctypes.byref(session)))
        self.session = session
        memory_info = ctypes.c_void_p()
        native.check(native.fn(
            69, ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.POINTER(ctypes.c_void_p),
        )(0, 0, ctypes.byref(memory_info)))
        self.memory_info = memory_info

    def close(self) -> None:
        self.ort.fn(94, None, ctypes.c_void_p)(self.memory_info)
        self.ort.fn(95, None, ctypes.c_void_p)(self.session)
        self.ort.fn(100, None, ctypes.c_void_p)(self.options)
        self.ort.fn(92, None, ctypes.c_void_p)(self.env)

    def run(self, batch: np.ndarray) -> np.ndarray:
        batch = np.ascontiguousarray(batch, dtype=np.float32)
        shape = (ctypes.c_int64 * 4)(len(batch), 3, self.input_size, self.input_size)
        value = ctypes.c_void_p()
        self.ort.check(self.ort.fn(
            49, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_int64), ctypes.c_size_t, ctypes.c_int,
            ctypes.POINTER(ctypes.c_void_p),
        )(
            self.memory_info, batch.ctypes.data, batch.nbytes, shape, 4, ONNX_FLOAT,
            ctypes.byref(value),
        ))
        inputs = (ctypes.c_void_p * 1)(value)
        output = ctypes.c_void_p()
        outputs = (ctypes.c_void_p * 1)(output)
        try:
            self.ort.check(self.ort.fn(
                9, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
                ctypes.POINTER(ctypes.c_char_p), ctypes.POINTER(ctypes.c_void_p),
                ctypes.c_size_t, ctypes.POINTER(ctypes.c_char_p), ctypes.c_size_t,
                ctypes.POINTER(ctypes.c_void_p),
            )(
                self.session, None, (ctypes.c_char_p * 1)(b"input"), inputs, 1,
                (ctypes.c_char_p * 1)(b"output"), 1, outputs,
            ))
            data = ctypes.c_void_p()
            self.ort.check(self.ort.fn(
                51, ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p),
            )(outputs[0], ctypes.byref(data)))
            return np.ctypeslib.as_array(
                ctypes.cast(data, ctypes.POINTER(ctypes.c_float)),
                shape=(len(batch), self.output_dims),
            ).copy()
        finally:
            if outputs[0]:
                self.ort.fn(96, None, ctypes.c_void_p)(outputs[0])
            self.ort.fn(96, None, ctypes.c_void_p)(value)


class StudentModel(nn.Module):
    def __init__(self, backbone_name: str, output_dims: int):
        super().__init__()
        torch.manual_seed(20261124)
        self.backbone = timm.create_model(backbone_name, pretrained=True, num_classes=0)
        if backbone_name.startswith("repvit_") and hasattr(self.backbone, "fuse"):
            self.backbone.fuse()
            self.reparameterized = True
        else:
            self.reparameterized = False
        self.pool = GeMPool()
        self.project = nn.Linear(self.backbone.num_features, output_dims)
        self.projection_seed = 20261124

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        features = self.backbone.forward_features(x)
        if features.ndim != 4:
            raise RuntimeError(f"expected NCHW backbone features, got {tuple(features.shape)}")
        return F.normalize(self.project(self.pool(features)), dim=1)


class GeMPool(nn.Module):
    def __init__(self, power: float = 3.0):
        super().__init__()
        self.power = power

    def forward(self, value: torch.Tensor) -> torch.Tensor:
        pooled = value.clamp_min(1e-6).pow(self.power).mean(dim=(2, 3)).pow(1.0 / self.power)
        return pooled


def run_command(args: list[str]) -> bytes:
    result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
    if result.returncode:
        raise RuntimeError(
            f"command failed ({result.returncode}): {' '.join(args)}\n"
            f"{result.stderr.decode(errors='replace')}"
        )
    return result.stdout


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(8 * 1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest().upper()


def verify_tool_versions() -> None:
    actual = {name: version(name) for name in PINNED_TOOLS}
    if actual != PINNED_TOOLS:
        raise RuntimeError(f"tool versions differ: expected={PINNED_TOOLS}, actual={actual}")


def preprocess_raw(raw: bytes, size: int) -> np.ndarray:
    frame_bytes = size * size * 3
    if len(raw) % frame_bytes:
        raise ValueError(f"raw RGB bytes {len(raw)} are not whole {size}x{size} frames")
    frames = np.frombuffer(raw, dtype=np.uint8).reshape(-1, size, size, 3)
    converted = frames.astype(np.float32)
    scale = np.float32(1.0) / (np.float32(255.0) * IMAGENET_STD)
    offset = -IMAGENET_MEAN / IMAGENET_STD
    converted = converted * scale + offset
    return np.ascontiguousarray(converted.transpose(0, 3, 1, 2))


def duration_seconds(ffprobe: Path, video: Path) -> float:
    output = run_command([
        str(ffprobe), "-v", "error", "-show_entries", "format=duration",
        "-of", "default=nokey=1:noprint_wrappers=1", str(video),
    ])
    return float(output.decode().strip())


def extract_frame(ffmpeg: Path, video: Path, when: float, size: int) -> np.ndarray:
    raw = run_command([
        str(ffmpeg), "-v", "error", "-nostdin", "-i", str(video),
        "-map", "0:v:0", "-an", "-sn", "-dn",
        "-vf", f"fps=1,{RESET_COLOR_TAGS},scale={size}:{size}",
        "-ss", f"{when:.3f}", "-frames:v", "1",
        "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1",
    ])
    return preprocess_raw(raw, size)


def extract_product_frame_sequence(
    ffmpeg: Path,
    video: Path,
    size: int,
    frames: int,
) -> np.ndarray:
    raw = run_command([
        str(ffmpeg), "-v", "error", "-hide_banner", "-nostdin", "-threads:v", "2",
        "-i", str(video), "-map", "0:v:0", "-an", "-sn", "-dn", "-vf",
        f"fps=1,{RESET_COLOR_TAGS},scale={size}:{size}", "-frames:v", str(frames),
        "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1",
    ])
    return preprocess_raw(raw, size)


def find_video(root: Path, stem: str) -> Path:
    matches = [
        path for path in root.rglob("*")
        if path.is_file() and path.stem == stem and path.suffix.lower() in VIDEO_SUFFIXES
    ]
    if len(matches) != 1:
        raise RuntimeError(f"expected one video for {stem} under {root}, found {matches}")
    return matches[0]


def vcsl_pairs(
    ground_truth: dict,
    split: dict,
    video_root: Path,
) -> list[dict]:
    heldout = set(split["holdout_queries"])
    query_set_by_video: dict[str, str] = {}
    pairs = []
    for row in ground_truth["positive_pairs"]:
        query_set = row.get("query_set")
        if not query_set:
            continue
        query_set_by_video[row["query_id"]] = query_set
        query_set_by_video[row["reference_id"]] = query_set
        if query_set not in heldout or row["query_id"] == row["reference_id"]:
            continue
        boxes = row.get("boxes") or []
        if not boxes:
            continue
        x1, y1, x2, y2 = map(float, boxes[0])
        pairs.append({
            "dataset": "vcsl",
            "label": 1,
            "query": row["query_id"],
            "reference": row["reference_id"],
            "query_times": [(x1 + x2) / 2.0],
            "reference_times": [(y1 + y2) / 2.0],
            "aligned": True,
        })
    for row in ground_truth["negative_pairs"]:
        if query_set_by_video.get(row["query_id"]) not in heldout:
            continue
        pairs.append({
            "dataset": "vcsl",
            "label": 0,
            "query": row["query_id"],
            "reference": row["reference_id"],
            "aligned": False,
        })
    for pair in pairs:
        pair["query_path"] = str(find_video(video_root, pair["query"]))
        pair["reference_path"] = str(find_video(video_root, pair["reference"]))
    return pairs


def fivr_pairs(ground_truth: dict, split: dict, video_root: Path) -> list[dict]:
    heldout = set(split["holdout_queries"])
    pairs = []
    for label, key in ((1, "positive_pairs"), (0, "hard_negative_pairs")):
        for row in ground_truth[key]:
            if row["query_id"] not in heldout:
                continue
            pairs.append({
                "dataset": "fivr",
                "label": label,
                "query": row["query_id"],
                "reference": row["target_id"],
                "aligned": False,
                "query_path": str(find_video(video_root, row["query_id"])),
                "reference_path": str(find_video(video_root, row["target_id"])),
            })
    return pairs


def synthetic_negative_pairs(manifest: Path, video_root: Path) -> dict[str, list[dict]]:
    rows = []
    for line in manifest.read_text(encoding="utf-8").splitlines():
        if not line:
            continue
        fields = line.split("\t")
        if len(fields) != 5:
            raise RuntimeError(f"malformed synthetic manifest row: {line}")
        rows.append({
            "file": fields[0],
            "item_type": fields[1],
            "source_id": fields[2],
        })
    out = {"same_background_neg": [], "black_screen_neg": []}
    for category in out:
        category_rows = [row for row in rows if row["item_type"] == category]
        for left_index, left in enumerate(category_rows):
            for right in category_rows[left_index + 1:]:
                out[category].append({
                    "dataset": "synthetic",
                    "category": category,
                    "label": 0,
                    "query": left["file"],
                    "reference": right["file"],
                    "query_path": str(video_root / left["file"]),
                    "reference_path": str(video_root / right["file"]),
                    "aligned": False,
                    "same_source": left["source_id"] == right["source_id"],
                })
    return out


def populate_unaligned_times(
    pairs: list[dict],
    ffprobe: Path,
    fractions: tuple[float, ...] = (0.25, 0.5, 0.75),
) -> None:
    durations: dict[str, float] = {}
    for pair in pairs:
        if pair["aligned"]:
            continue
        for side in ("query", "reference"):
            path = pair[f"{side}_path"]
            if path not in durations:
                durations[path] = duration_seconds(ffprobe, Path(path))
            duration = durations[path]
            pair[f"{side}_times"] = [
                min(max(duration * fraction, 0.0), max(duration - 0.1, 0.0))
                for fraction in fractions
            ]


def export_student(
    backbone_name: str,
    size: int,
    output_dims: int,
    destination: Path,
) -> dict[str, object]:
    model = StudentModel(backbone_name, output_dims).eval()
    cfg = model.backbone.pretrained_cfg
    repo = cfg["hf_hub_id"]
    weight_url = f"https://huggingface.co/{repo}/resolve/main/model.safetensors"
    weight_path = Path(hf_hub_download(repo, "model.safetensors"))
    sample = torch.zeros((1, 3, size, size), dtype=torch.float32)
    torch.onnx.export(
        model,
        sample,
        str(destination),
        input_names=["input"],
        output_names=["output"],
        dynamic_axes={"input": {0: "batch"}, "output": {0: "batch"}},
        opset_version=20,
        do_constant_folding=True,
        dynamo=False,
    )
    exported = onnx.load(str(destination))
    onnx.checker.check_model(exported)
    with torch.inference_mode():
        reference = model(sample).numpy()
    return {
        "backbone": backbone_name,
        "size": size,
        "dims": output_dims,
        "onnx_path": str(destination),
        "onnx_bytes": destination.stat().st_size,
        "onnx_sha256": sha256(destination),
        "pretrained_repo": repo,
        "pretrained_tag": cfg.get("tag"),
        "pretrained_url": weight_url,
        "pretrained_sha256": sha256(weight_path),
        "pretrained_license": cfg.get("license"),
        "projection": "random Kaiming uniform Linear, seed 20261124",
        "repvit_reparameterized": model.reparameterized,
        "torch_output_norm": float(np.linalg.norm(reference, axis=1).mean()),
    }


def benchmark_session(
    session: NativeSession,
    batch: np.ndarray,
    warmup: int,
    runs: int,
) -> dict[str, float]:
    for _ in range(warmup):
        session.run(batch)
    timings = []
    for _ in range(runs):
        start = time.perf_counter()
        session.run(batch)
        timings.append((time.perf_counter() - start) * 1000.0 / len(batch))
    ordered = sorted(timings)
    return {
        "per_frame_mean_ms": statistics.fmean(timings),
        "per_frame_median_ms": statistics.median(timings),
        "per_frame_p95_ms": ordered[max(0, int(np.ceil(len(ordered) * 0.95)) - 1)],
    }


def extract_pair_frames(
    pairs: list[dict],
    ffmpeg: Path,
    size: int,
) -> tuple[np.ndarray, dict[tuple[int, str, int], int]]:
    keys = []
    for pair_index, pair in enumerate(pairs):
        for side in ("query", "reference"):
            for frame_index, when in enumerate(pair[f"{side}_times"]):
                key = (pair_index, side, frame_index)
                keys.append((key, Path(pair[f"{side}_path"]), when))
    arrays = []
    lookup = {}
    unique = {}
    for key, path, when in keys:
        frame_key = (str(path), round(when, 3))
        if frame_key not in unique:
            unique[frame_key] = len(arrays)
            arrays.append(extract_frame(ffmpeg, path, when, size)[0])
        lookup[key] = unique[frame_key]
    return np.stack(arrays), lookup


def run_embeddings(session: NativeSession, frames: np.ndarray, batch_size: int) -> np.ndarray:
    batches = [
        session.run(frames[start:start + batch_size])
        for start in range(0, len(frames), batch_size)
    ]
    return np.concatenate(batches, axis=0)


def pair_scores(pairs: list[dict], embeddings: np.ndarray, lookup: dict) -> list[float]:
    scores = []
    for pair_index, pair in enumerate(pairs):
        query = embeddings[[
            lookup[(pair_index, "query", i)]
            for i in range(len(pair["query_times"]))
        ]]
        reference = embeddings[[
            lookup[(pair_index, "reference", i)]
            for i in range(len(pair["reference_times"]))
        ]]
        similarity = query @ reference.T
        scores.append(float(similarity.max()))
    return scores


def score_distribution(scores: list[float], threshold: float) -> dict[str, float | int]:
    values = np.asarray(scores, dtype=np.float32)
    return {
        "count": len(scores),
        "min": float(np.min(values)),
        "p5": float(np.quantile(values, 0.05, method="linear")),
        "median": float(np.median(values)),
        "mean": float(np.mean(values)),
        "p95": float(np.quantile(values, 0.95, method="linear")),
        "max": float(np.max(values)),
        "fpr_at_sscd_threshold": float(np.mean(values >= threshold)),
    }


def cosine_rows(left: np.ndarray, right: np.ndarray) -> np.ndarray:
    numerator = np.einsum("ij,ij->i", left, right)
    denominator = np.linalg.norm(left, axis=1) * np.linalg.norm(right, axis=1)
    return np.divide(numerator, denominator, out=np.zeros_like(numerator), where=denominator > 0)


def normalize_rows(values: np.ndarray) -> np.ndarray:
    norm = np.linalg.norm(values, axis=1, keepdims=True)
    return np.divide(values, norm, out=np.zeros_like(values), where=norm > np.finfo(np.float32).eps)


def quantize_fixed_int8(values: np.ndarray) -> np.ndarray:
    return np.rint(np.clip(values / np.float32(1.0 / 127.0), -127, 127)).astype(np.int8)


def dequantize_fixed_int8(values: np.ndarray) -> np.ndarray:
    return values.astype(np.float32) * np.float32(1.0 / 127.0)


def pca_project(values: np.ndarray, matrix_path: Path) -> np.ndarray:
    data = np.frombuffer(matrix_path.read_bytes(), dtype="<f4").astype(np.float32)
    mean = data[:SSCD_DIMS]
    components = data[SSCD_DIMS:].reshape(128, SSCD_DIMS)
    projected = (values - mean) @ components.T
    norm = np.linalg.norm(projected, axis=1, keepdims=True) + np.float32(1e-7)
    return projected / norm


def quantize_dynamic_int8(values: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    maximum = np.max(np.abs(values), axis=1, keepdims=True)
    scale = np.where(maximum > 0, maximum / np.float32(127.0), np.float32(0.0))
    raw = np.where(scale > 0, values / scale, np.float32(0.0))
    return np.rint(np.clip(raw, -127, 127)).astype(np.int8), scale.astype(np.float32)


def validate_sscd_path(
    native: NativeOrt,
    model_path: Path,
    product_db: Path,
    ffmpeg: Path,
    pca_path: Path,
    frames: int,
    intra_threads: int,
    batch_size: int,
) -> dict[str, object]:
    if frames <= 0:
        raise RuntimeError("SSCD validation frame count must be positive")
    with sqlite3.connect(product_db) as connection:
        row = connection.execute(
            "SELECT f.path,e.sample_count,e.dims,e.scale,e.blob,e.reused "
            "FROM files f JOIN learned_embeddings e ON e.file_id=f.id "
            "WHERE e.status='DONE' AND e.model_id='sscd_disc_mixup_fp32_onnx_v1' "
            "AND e.sample_count >= ? AND e.dims = 512 ORDER BY f.id LIMIT 1",
            (frames,),
        ).fetchone()
    if row is None:
        raise RuntimeError(f"no compatible SSCD embedding row with {frames} frames in {product_db}")
    path, sample_count, dims, scale, blob, reused = row
    if abs(scale - 1.0 / 127.0) > 1e-7:
        raise RuntimeError(f"unexpected stored embedding scale {scale}")
    stored = np.frombuffer(blob, dtype=np.int8).reshape(sample_count, dims)[:frames].copy()
    stored_float = dequantize_fixed_int8(stored)
    tensors = extract_product_frame_sequence(ffmpeg, Path(path), SSCD_SIZE, frames)
    session = NativeSession(native, model_path, SSCD_SIZE, SSCD_DIMS, intra_threads)
    script_float = run_embeddings(session, tensors, batch_size)
    session.close()
    script_float = normalize_rows(script_float.astype(np.float32))
    script_int8 = quantize_fixed_int8(script_float)
    script_dequantized = dequantize_fixed_int8(script_int8)
    frame_cosine = cosine_rows(stored_float, script_dequantized)
    float_cosine = cosine_rows(stored_float, script_float)

    stored_pca = pca_project(stored_float, pca_path)
    script_pca = pca_project(script_float, pca_path)
    stored_pca_i8, stored_pca_scale = quantize_dynamic_int8(stored_pca)
    script_pca_i8, script_pca_scale = quantize_dynamic_int8(script_pca)
    stored_pca_deq = stored_pca_i8.astype(np.float32) * stored_pca_scale
    script_pca_deq = script_pca_i8.astype(np.float32) * script_pca_scale
    pca_cosine = cosine_rows(stored_pca_deq, script_pca_deq)
    exact_bytes = np.count_nonzero(stored != script_int8, axis=1)
    return {
        "product_db": str(product_db),
        "video": path,
        "frames": frames,
        "ffmpeg": (
            "fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=320:320; "
            "rgb24; CHW; x/255-mean/std using Rust scale/offset arithmetic"
        ),
        "stored": {
            "model_id": "sscd_disc_mixup_fp32_onnx_v1",
            "dims": 512,
            "scale": scale,
            "reused": reused,
        },
        "per_frame": [
            {
                "frame": index,
                "float_cosine": float(value),
                "int8_512_cosine": float(frame_cosine[index]),
                "pca128_int8_cosine": float(pca_cosine[index]),
                "int8_512_different_bytes": int(exact_bytes[index]),
            }
            for index, value in enumerate(float_cosine)
        ],
        "summary": {
            "float_cosine_mean": float(np.mean(float_cosine)),
            "float_cosine_min": float(np.min(float_cosine)),
            "int8_512_cosine_mean": float(np.mean(frame_cosine)),
            "int8_512_cosine_min": float(np.min(frame_cosine)),
            "pca128_int8_cosine_mean": float(np.mean(pca_cosine)),
            "pca128_int8_cosine_min": float(np.min(pca_cosine)),
            "byte_exact_frames": int(np.count_nonzero(exact_bytes == 0)),
        },
        "pca_note": (
            "Product PCA-128 is normally applied after 8-s mean pooling; the per-frame "
            "projection here applies the identical PCA and dynamic int8 quantizer to both "
            "stored and freshly inferred frame vectors only as an equivalence diagnostic."
        ),
    }


def roc_auc(labels: list[int], scores: list[float]) -> float:
    positives = [(label, score) for label, score in zip(labels, scores) if label == 1]
    negatives = [score for label, score in zip(labels, scores) if label == 0]
    if not positives or not negatives:
        return float("nan")
    wins = sum(
        1.0 if positive > negative else 0.5 if positive == negative else 0.0
        for _, positive in positives
        for negative in negatives
    )
    return wins / (len(positives) * len(negatives))


def operating_point(labels: list[int], scores: list[float], threshold: float) -> dict[str, float]:
    positive = sum(labels)
    negative = len(labels) - positive
    true_positive = sum(score >= threshold for score, label in zip(scores, labels) if label)
    false_positive = sum(score >= threshold for score, label in zip(scores, labels) if not label)
    return {
        "threshold": threshold,
        "tpr": true_positive / positive if positive else float("nan"),
        "fpr": false_positive / negative if negative else float("nan"),
    }


def threshold_at_fpr(labels: list[int], scores: list[float], target_fpr: float) -> float:
    negative_scores = sorted((score for label, score in zip(labels, scores) if not label), reverse=True)
    if target_fpr <= 0:
        return float(np.nextafter(negative_scores[0], np.inf))
    allowed = min(len(negative_scores), int(round(target_fpr * len(negative_scores))))
    return negative_scores[allowed - 1] if allowed else float("inf")


def cpu_report() -> dict[str, object]:
    model = platform.processor()
    if os.name == "nt":
        raw = run_command([
            "powershell", "-NoProfile", "-Command",
            "(Get-CimInstance Win32_Processor | Select-Object -First 1).Name",
        ])
        model = raw.decode(errors="replace").strip() or model
        kernel32 = ctypes.windll.kernel32
        avx2 = bool(kernel32.IsProcessorFeaturePresent(40))
        avx512 = bool(kernel32.IsProcessorFeaturePresent(41))
    else:
        avx2 = avx512 = False
    return {
        "model": model,
        "logical_processors": os.cpu_count(),
        "avx2": avx2,
        "avx512": avx512,
        "vnni": False if not avx512 else None,
        "vnni_detection": "absent because AVX-512 is absent" if not avx512 else "not exposed",
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    root = Path(__file__).resolve().parents[1]
    parser.add_argument("--repo-root", type=Path, default=root)
    parser.add_argument("--output-dir", type=Path, default=root / "data/eval/student-backbones")
    parser.add_argument("--real-root", type=Path, default=root / "data/eval/real")
    parser.add_argument("--synthetic-dir", type=Path, default=root / "data/eval/corpus_v2")
    parser.add_argument("--sscd-model", type=Path, default=root / "vendor/models/files/sscd_disc_mixup.onnx")
    parser.add_argument("--pca-model", type=Path, default=root / "vendor/models/sscd_pca128_v2.bin")
    parser.add_argument("--ort-dll", type=Path, default=root / "vendor/onnxruntime/windows-x86_64/onnxruntime.dll")
    parser.add_argument("--ffmpeg-dir", type=Path, default=root / "vendor/ffmpeg/windows-x86_64")
    parser.add_argument("--intra-threads", type=int, default=2)
    parser.add_argument("--batch-size", type=int, default=16)
    parser.add_argument("--warmup", type=int, default=3)
    parser.add_argument("--runs", type=int, default=20)
    parser.add_argument("--sscd-product-db", type=Path)
    parser.add_argument("--validation-frames", type=int, default=20)
    parser.add_argument("--validation-only", action="store_true")
    args = parser.parse_args()

    verify_tool_versions()
    output = args.output_dir.resolve()
    output.mkdir(parents=True, exist_ok=True)
    ffmpeg = args.ffmpeg_dir / "ffmpeg.exe"
    ffprobe = args.ffmpeg_dir / "ffprobe.exe"
    native = NativeOrt(args.ort_dll)

    path_validation = None
    if args.sscd_product_db:
        path_validation = validate_sscd_path(
            native,
            args.sscd_model,
            args.sscd_product_db.resolve(),
            ffmpeg,
            args.pca_model,
            args.validation_frames,
            args.intra_threads,
            args.batch_size,
        )
        validation_path = output / "sscd-path-validation.json"
        validation_path.write_text(json.dumps(path_validation, indent=2), encoding="utf-8")
        print(json.dumps({
            "event": "sscd-path-validation",
            "results": str(validation_path),
            **path_validation["summary"],
        }), flush=True)
        if args.validation_only:
            return 0

    vcsl_gt = json.loads((args.real_root / "vcsl/ground_truth.json").read_text(encoding="utf-8"))
    fivr_gt = json.loads((args.real_root / "fivr/ground_truth.json").read_text(encoding="utf-8"))
    vcsl_split = json.loads((root / "crates/dupesift-membench/splits/vcsl_splits.json").read_text())
    fivr_split = json.loads((root / "crates/dupesift-membench/splits/fivr_splits.json").read_text())
    pairs = vcsl_pairs(vcsl_gt, vcsl_split, args.real_root / "vcsl/videos")
    fivr_holdout = fivr_pairs(fivr_gt, fivr_split, args.real_root / "fivr/videos")
    pairs.extend(fivr_holdout)
    populate_unaligned_times(pairs, ffprobe)
    synthetic_sets = synthetic_negative_pairs(
        args.synthetic_dir / "manifest.tsv",
        args.synthetic_dir,
    )
    for synthetic_pairs in synthetic_sets.values():
        for pair in synthetic_pairs:
            if not Path(pair["query_path"]).is_file() or not Path(pair["reference_path"]).is_file():
                raise RuntimeError(f"synthetic pair references missing video: {pair}")
        populate_unaligned_times(synthetic_pairs, ffprobe)
    if not any(pair["label"] == 0 for pair in pairs) or not any(pair["label"] == 1 for pair in pairs):
        raise RuntimeError("held-out VCSL/FIVR pairs need both positive and negative labels")

    labels = [pair["label"] for pair in pairs]
    timing_batch_frames = np.random.default_rng(20261124).random(
        (args.batch_size, 3, max(INPUT_SIZES + (SSCD_SIZE,)), max(INPUT_SIZES + (SSCD_SIZE,))),
        dtype=np.float32,
    )
    results = {
        "scope": "offline ImageNet-pretrained backbone lower bound; no product code",
        "rdcd": {
            "status": "source-blocked",
            "official_urls": [
                "https://drive.google.com/file/d/1u5T50kFOzaLlS-Q9stWLWw0E8WS7BYnO/view?usp=drive_link",
                "https://drive.google.com/file/d/1LAWfP8d3_voxvmHrTRdCGIkN49fCAp-6/view?usp=drive_link",
            ],
            "observed": "README links contain 2,050,000 precomputed embeddings only, no model parameters",
            "sha256": {
                "rdcd-effnet-b0-128.pt": "BA3182049ABB57D6D7A0C7A92DC005571E3F6520D6CF71EBF9810CFA2E7E0F9A",
                "rdcd-effnet-b0-256.pt": "FEAC7ADB6E1E3A8C2A36A2A21C0DBC271F1CE524A8D60F576679A90E12E71499",
            },
            "weight_license": "unstated separately; repository code is MIT",
        },
        "tooling": {**PINNED_TOOLS, "python": sys.version.split()[0]},
        "runtime": {
            "version": native.version,
            "dll": str(args.ort_dll),
            "intra_threads": args.intra_threads,
            "batch_size": args.batch_size,
        },
        "cpu": cpu_report(),
        "pair_protocol": {
            "split": "repository VCSL/FIVR held-out query lists",
            "vcsl_positive": (
                "77 different-video pairs; one frame from the midpoint of the first VCSL "
                "annotated segment box in each video"
            ),
            "vcsl_negative": (
                "40 labeled VCSL different-video pairs; three frames at 25/50/75% duration "
                "from each video and max cosine over the 3x3 matrix"
            ),
            "same_video_pairs": 0,
            "decode": (
                "input-relative fps=1, then output -ss to the requested second; no fast "
                "input seek; scale/no aspect preservation and exact product color reset"
            ),
            "counts": {
                "vcsl": sum(pair["dataset"] == "vcsl" for pair in pairs),
                "vcsl_positive": sum(pair["dataset"] == "vcsl" and pair["label"] for pair in pairs),
                "vcsl_negative": sum(pair["dataset"] == "vcsl" and not pair["label"] for pair in pairs),
                "fivr": len(fivr_holdout),
                "fivr_positive": sum(pair["label"] for pair in fivr_holdout),
                "fivr_negative": sum(not pair["label"] for pair in fivr_holdout),
            },
        },
        "sscd": {},
        "sscd_path_validation": path_validation,
        "synthetic_negatives": {
            category: {
                "pair_count": len(category_pairs),
                "same_source_pairs": sum(pair["same_source"] for pair in category_pairs),
                "threshold": 0.64,
                "models": {},
            }
            for category, category_pairs in synthetic_sets.items()
        },
        "students": {},
    }

    sscd_frames, sscd_lookup = extract_pair_frames(pairs, ffmpeg, SSCD_SIZE)
    sscd_session = NativeSession(native, args.sscd_model, SSCD_SIZE, SSCD_DIMS, args.intra_threads)
    sscd_embeddings = run_embeddings(sscd_session, sscd_frames, args.batch_size)
    sscd_scores = pair_scores(pairs, sscd_embeddings, sscd_lookup)
    sscd_latency = benchmark_session(
        sscd_session,
        np.ascontiguousarray(timing_batch_frames[:, :, :SSCD_SIZE, :SSCD_SIZE]),
        args.warmup,
        args.runs,
    )
    sscd_session.close()
    sscd_op = operating_point(labels, sscd_scores, 0.64)
    for category, category_pairs in synthetic_sets.items():
        category_frames, category_lookup = extract_pair_frames(category_pairs, ffmpeg, SSCD_SIZE)
        category_session = NativeSession(
            native, args.sscd_model, SSCD_SIZE, SSCD_DIMS, args.intra_threads
        )
        category_embeddings = run_embeddings(category_session, category_frames, args.batch_size)
        category_session.close()
        category_scores = pair_scores(category_pairs, category_embeddings, category_lookup)
        results["synthetic_negatives"][category]["models"]["sscd"] = {
            "score_distribution": score_distribution(category_scores, 0.64),
            "pair_scores": category_scores,
        }
    results["sscd"] = {
        "latency": sscd_latency,
        "auc": roc_auc(labels, sscd_scores),
        "operating_point": sscd_op,
        "pair_scores": sscd_scores,
        "score_summary": {
            "positive_mean": statistics.fmean(score for score, label in zip(sscd_scores, labels) if label),
            "negative_mean": statistics.fmean(score for score, label in zip(sscd_scores, labels) if not label),
        },
    }

    for backbone in BACKBONES:
        results["students"][backbone] = {}
    for size in INPUT_SIZES:
        frames, lookup = extract_pair_frames(pairs, ffmpeg, size)
        synthetic_inputs = {
            category: extract_pair_frames(category_pairs, ffmpeg, size)
            for category, category_pairs in synthetic_sets.items()
        }
        for backbone in BACKBONES:
            results["students"][backbone][str(size)] = {}
            for output_dims in OUTPUT_DIMS:
                model_path = output / f"{backbone}-{size}-{output_dims}.onnx"
                model_info = export_student(backbone, size, output_dims, model_path)
                session = NativeSession(native, model_path, size, output_dims, args.intra_threads)
                embeddings = run_embeddings(session, frames, args.batch_size)
                scores = pair_scores(pairs, embeddings, lookup)
                latency = benchmark_session(
                    session,
                    np.ascontiguousarray(timing_batch_frames[:, :, :size, :size]),
                    args.warmup,
                    args.runs,
                )
                session.close()
                threshold = threshold_at_fpr(labels, scores, sscd_op["fpr"])
                item = {
                    **model_info,
                    "latency": latency,
                    "speedup_vs_sscd": (
                        sscd_latency["per_frame_median_ms"] / latency["per_frame_median_ms"]
                    ),
                    "auc": roc_auc(labels, scores),
                    "operating_point": operating_point(labels, scores, threshold),
                    "pair_scores": scores,
                    "score_summary": {
                        "positive_mean": statistics.fmean(
                            score for score, label in zip(scores, labels) if label
                        ),
                        "negative_mean": statistics.fmean(
                            score for score, label in zip(scores, labels) if not label
                        ),
                    },
                }
                results["students"][backbone][str(size)][str(output_dims)] = item
                for category, category_pairs in synthetic_sets.items():
                    category_frames, category_lookup = synthetic_inputs[category]
                    category_session = NativeSession(
                        native, model_path, size, output_dims, args.intra_threads
                    )
                    category_embeddings = run_embeddings(
                        category_session, category_frames, args.batch_size
                    )
                    category_session.close()
                    category_scores = pair_scores(
                        category_pairs, category_embeddings, category_lookup
                    )
                    results["synthetic_negatives"][category]["models"][
                        f"{backbone}-{size}-{output_dims}"
                    ] = {
                        "score_distribution": score_distribution(category_scores, 0.64),
                        "pair_scores": category_scores,
                    }
                print(json.dumps({
                    "event": "measured",
                    "backbone": backbone,
                    "size": size,
                    "dims": output_dims,
                    "median_ms": latency["per_frame_median_ms"],
                    "speedup": item["speedup_vs_sscd"],
                    "auc": item["auc"],
                    "tpr_at_sscd_fpr": item["operating_point"]["tpr"],
                }), flush=True)
                (output / "results.json").write_text(
                    json.dumps(results, indent=2), encoding="utf-8"
                )
    print(json.dumps({"event": "complete", "results": str(output / "results.json")}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
