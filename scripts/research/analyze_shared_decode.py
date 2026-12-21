#!/usr/bin/env python3
"""Analyze raw-frame parity and source timestamp shifts for shared-decode probes."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import struct
from pathlib import Path

import numpy as np


def frame_rows(path: Path) -> list[dict[str, object]]:
    time_base = 1.0
    rows: list[dict[str, object]] = []
    for raw in path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") and ": " not in line:
            continue
        if line.startswith("#tb 0:"):
            num, den = line.split(":", 1)[1].strip().split("/", 1)
            time_base = float(num) / float(den)
            continue
        if line.startswith("#"):
            continue
        parts = [part.strip() for part in line.split(",")]
        if len(parts) < 6:
            continue
        rows.append(
            {
                "pts": float(parts[2]) * time_base,
                "size": int(parts[-2]),
                "hash": parts[-1],
            }
        )
    return rows


def raw_summary(
    base_path: Path,
    candidate_path: Path,
    base_frame_bytes: int,
    candidate_frame_bytes: int,
) -> dict[str, object]:
    base_len = base_path.stat().st_size
    candidate_len = candidate_path.stat().st_size
    base_count, base_tail = divmod(base_len, base_frame_bytes)
    candidate_count, candidate_tail = divmod(candidate_len, candidate_frame_bytes)
    max_abs = -1
    mismatched = 0
    compared = min(base_count, candidate_count) if base_frame_bytes == candidate_frame_bytes else 0
    if base_frame_bytes != candidate_frame_bytes:
        mismatched = max(base_count, candidate_count)
    elif compared:
        with base_path.open("rb") as base, candidate_path.open("rb") as candidate:
            for _ in range(compared):
                left = np.frombuffer(base.read(base_frame_bytes), dtype=np.uint8)
                right = np.frombuffer(candidate.read(candidate_frame_bytes), dtype=np.uint8)
                if not np.array_equal(left, right):
                    mismatched += 1
                difference = np.subtract(left, right, dtype=np.int16)
                np.abs(difference, out=difference)
                max_abs = max(max_abs, int(difference.max(initial=0)))
    return {
        "base_bytes": base_len,
        "candidate_bytes": candidate_len,
        "base_frames": base_count,
        "candidate_frames": candidate_count,
        "base_tail_bytes": base_tail,
        "candidate_tail_bytes": candidate_tail,
        "compared_frames": compared,
        "mismatched_frames": mismatched + (
            abs(base_count - candidate_count) if base_frame_bytes == candidate_frame_bytes else 0
        ),
        "max_abs_diff": None if base_frame_bytes != candidate_frame_bytes else max_abs,
        "byte_identical": (
            base_frame_bytes == candidate_frame_bytes
            and base_len == candidate_len
            and mismatched == 0
            and base_tail == 0
            and candidate_tail == 0
        ),
    }


def dct_basis(repo: Path) -> np.ndarray:
    source = (repo / "crates/dupesift-fingerprint/src/dct_basis.rs").read_text(encoding="utf-8")
    bits = [int(token.replace("_", ""), 16) for token in re.findall(r"0x[0-9a-fA-F_]{16}", source)]
    if len(bits) != 32 * 32:
        raise RuntimeError(f"expected 1024 DCT basis bits, found {len(bits)}")
    return np.asarray([struct.unpack(">d", value.to_bytes(8, "big"))[0] for value in bits]).reshape(32, 32)


def phashes(raw_path: Path, width: int, height: int, basis: np.ndarray) -> tuple[list[int], np.ndarray]:
    frame_bytes = width * height
    hashes: list[int] = []
    grids: list[np.ndarray] = []
    with raw_path.open("rb") as stream:
        while True:
            raw = stream.read(frame_bytes)
            if len(raw) != frame_bytes:
                break
            image = np.frombuffer(raw, dtype=np.uint8).reshape(height, width)
            grid = np.empty((32, 32), dtype=np.float64)
            for ty in range(32):
                y0 = ty * height // 32
                y1 = max((ty + 1) * height // 32, y0 + 1)
                y1 = min(y1, height)
                for tx in range(32):
                    x0 = tx * width // 32
                    x1 = max((tx + 1) * width // 32, x0 + 1)
                    x1 = min(x1, width)
                    grid[ty, tx] = image[y0:y1, x0:x1].sum(dtype=np.uint32) / ((y1 - y0) * (x1 - x0))
            low = basis[:, :8].T @ grid @ basis[:, :8]
            low = np.asarray(low, dtype=np.float64)
            energy = float(np.square(low.flat[1:]).sum())
            value = 0
            if energy >= 30_000.0:
                ordered = np.sort(low, axis=None)
                median = (float(ordered[31]) + float(ordered[32])) / 2.0
                for index, coefficient in enumerate(low.flat):
                    if coefficient > median:
                        value |= 1 << (63 - index)
            hashes.append(value)
            grids.append(grid)
    return hashes, np.mean(np.stack(grids), axis=0) if grids else np.empty((32, 32))


def phash_summary(
    base_path: Path,
    candidate_path: Path,
    base_width: int,
    base_height: int,
    candidate_width: int,
    candidate_height: int,
    basis: np.ndarray,
) -> dict[str, object]:
    base, base_mean_grid = phashes(base_path, base_width, base_height, basis)
    candidate, candidate_mean_grid = phashes(candidate_path, candidate_width, candidate_height, basis)

    def global_hash(grid: np.ndarray) -> int:
        low = basis[:, :8].T @ grid @ basis[:, :8]
        energy = float(np.square(np.asarray(low.flat[1:])).sum())
        if energy < 30_000.0:
            return 0
        ordered = np.sort(low, axis=None)
        median = (float(ordered[31]) + float(ordered[32])) / 2.0
        value = 0
        for index, coefficient in enumerate(low.flat):
            if coefficient > median:
                value |= 1 << (63 - index)
        return value

    compared = min(len(base), len(candidate))
    distances = [(left ^ right).bit_count() for left, right in zip(base, candidate, strict=False)]
    base_global = global_hash(base_mean_grid)
    candidate_global = global_hash(candidate_mean_grid)
    return {
        "base_frames": len(base),
        "candidate_frames": len(candidate),
        "identical_frames": sum(distance == 0 for distance in distances),
        "mismatched_frames": sum(distance != 0 for distance in distances) + abs(len(base) - len(candidate)),
        "max_hamming_distance": max(distances) if distances else None,
        "mean_hamming_distance": sum(distances) / len(distances) if distances else None,
        "base_global_phash": f"{base_global:016x}",
        "candidate_global_phash": f"{candidate_global:016x}",
        "global_byte_identical": base_global == candidate_global,
    }


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def source_shift(
    base_output: Path,
    candidate_output: Path,
    base_source: Path,
    candidate_source: Path,
) -> dict[str, object]:
    base_out = frame_rows(base_output)
    candidate_out = frame_rows(candidate_output)
    base_source_rows = frame_rows(base_source)
    candidate_source_rows = frame_rows(candidate_source)

    def lookup(rows: list[dict[str, object]]) -> dict[str, list[float]]:
        result: dict[str, list[float]] = {}
        for row in rows:
            result.setdefault(str(row["hash"]), []).append(float(row["pts"]))
        return result

    base_lookup = lookup(base_source_rows)
    candidate_lookup = lookup(candidate_source_rows)
    shifts: list[float] = []
    unresolved = 0
    mismatched = 0
    for base, candidate in zip(base_out, candidate_out, strict=False):
        if base["hash"] == candidate["hash"]:
            continue
        mismatched += 1
        output_pts = float(base["pts"])
        left = base_lookup.get(str(base["hash"]), [])
        right = candidate_lookup.get(str(candidate["hash"]), [])
        if not left or not right:
            unresolved += 1
            continue
        base_pts = min(left, key=lambda value: abs(value - output_pts))
        candidate_pts = min(right, key=lambda value: abs(value - output_pts))
        shifts.append(candidate_pts - base_pts)

    values = np.asarray(shifts, dtype=np.float64)
    if values.size:
        stats = {
            "matched_shifts": int(values.size),
            "min_seconds": float(values.min()),
            "p05_seconds": float(np.quantile(values, 0.05)),
            "median_seconds": float(np.median(values)),
            "p95_seconds": float(np.quantile(values, 0.95)),
            "max_seconds": float(values.max()),
        }
    else:
        stats = {
            "matched_shifts": 0,
            "min_seconds": None,
            "p05_seconds": None,
            "median_seconds": None,
            "p95_seconds": None,
            "max_seconds": None,
        }
    stats["mismatched_frames"] = mismatched + abs(len(base_out) - len(candidate_out))
    stats["unresolved_frames"] = unresolved
    return stats


def embedding_cosines(
    base_path: Path,
    candidate_path: Path,
    model_path: Path,
    frame_bytes: int,
    max_frames: int,
) -> dict[str, object]:
    import onnxruntime as ort

    options = ort.SessionOptions()
    options.intra_op_num_threads = 2
    options.inter_op_num_threads = 1
    session = ort.InferenceSession(
        str(model_path),
        sess_options=options,
        providers=["CPUExecutionProvider"],
    )
    input_name = session.get_inputs()[0].name
    output_name = session.get_outputs()[0].name
    mean = np.asarray([0.485, 0.456, 0.406], dtype=np.float32)
    std = np.asarray([0.229, 0.224, 0.225], dtype=np.float32)
    cosines: list[float] = []
    compared = 0
    with base_path.open("rb") as base, candidate_path.open("rb") as candidate:
        while compared < max_frames:
            left_raw = base.read(frame_bytes)
            right_raw = candidate.read(frame_bytes)
            if len(left_raw) != frame_bytes or len(right_raw) != frame_bytes:
                break
            left = np.frombuffer(left_raw, dtype=np.uint8).reshape(320, 320, 3)
            right = np.frombuffer(right_raw, dtype=np.uint8).reshape(320, 320, 3)
            tensors = np.stack(
                [
                    ((left.astype(np.float32) / 255.0 - mean) / std).transpose(2, 0, 1),
                    ((right.astype(np.float32) / 255.0 - mean) / std).transpose(2, 0, 1),
                ]
            )
            outputs = session.run([output_name], {input_name: tensors})[0]
            norms = np.linalg.norm(outputs, axis=1, keepdims=True)
            normalized = outputs / np.where(norms > np.finfo(np.float32).eps, norms, 1.0)
            cosines.append(float(np.dot(normalized[0], normalized[1])))
            compared += 1
    values = np.asarray(cosines, dtype=np.float64)
    if not values.size:
        return {
            "compared": 0,
            "mean": None,
            "min": None,
            "p05": None,
            "median": None,
        }
    return {
        "compared": int(values.size),
        "mean": float(values.mean()),
        "min": float(values.min()),
        "p05": float(np.quantile(values, 0.05)),
        "median": float(np.median(values)),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--base-gray", type=Path, required=True)
    parser.add_argument("--candidate-gray", type=Path, required=True)
    parser.add_argument("--base-rgb", type=Path, required=True)
    parser.add_argument("--candidate-rgb", type=Path, required=True)
    parser.add_argument("--gray-width", type=int, required=True)
    parser.add_argument("--gray-height", type=int, required=True)
    parser.add_argument("--candidate-gray-width", type=int, required=True)
    parser.add_argument("--candidate-gray-height", type=int, required=True)
    parser.add_argument("--input-size", type=int, default=320)
    parser.add_argument("--base-rgb-hash", type=Path)
    parser.add_argument("--candidate-rgb-hash", type=Path)
    parser.add_argument("--base-source-hash", type=Path)
    parser.add_argument("--candidate-source-hash", type=Path)
    parser.add_argument("--onnx", type=Path)
    parser.add_argument("--repo", type=Path)
    parser.add_argument("--embed-max-frames", type=int, default=8)
    args = parser.parse_args()

    gray = raw_summary(
        args.base_gray,
        args.candidate_gray,
        args.gray_width * args.gray_height,
        args.candidate_gray_width * args.candidate_gray_height,
    )
    rgb_bytes = args.input_size * args.input_size * 3
    rgb = raw_summary(args.base_rgb, args.candidate_rgb, rgb_bytes, rgb_bytes)
    result: dict[str, object] = {
        "gray": gray,
        "rgb": rgb,
        "gray_sha256": sha256_file(args.candidate_gray),
        "rgb_sha256": sha256_file(args.candidate_rgb),
    }
    if args.repo:
        result["phash"] = phash_summary(
            args.base_gray,
            args.candidate_gray,
            args.gray_width,
            args.gray_height,
            args.candidate_gray_width,
            args.candidate_gray_height,
            dct_basis(args.repo),
        )
    if all(
        value is not None
        for value in (
            args.base_rgb_hash,
            args.candidate_rgb_hash,
            args.base_source_hash,
            args.candidate_source_hash,
        )
    ):
        result["rgb_timestamp_shift"] = source_shift(
            args.base_rgb_hash,
            args.candidate_rgb_hash,
            args.base_source_hash,
            args.candidate_source_hash,
        )
    if args.onnx:
        result["embedding_cosine"] = embedding_cosines(
            args.base_rgb,
            args.candidate_rgb,
            args.onnx,
            rgb_bytes,
            args.embed_max_frames,
        )
    print(json.dumps(result, separators=(",", ":"), ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
