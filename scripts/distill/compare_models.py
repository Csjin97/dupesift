#!/usr/bin/env python3
"""Per-frame embedding agreement between two student ONNX models (QAT gate A2).

Feeds the same preprocessed frames to a reference model (the product FP32
student) and a candidate (for example the QAT QDQ export) and reports the
cosine distribution plus the worst frames. Frames must be held out from
training and calibration; use real 1 fps product frames (VCSL/FIVR/VCDB
samples), not synthetic patterns.

Gate (docs/superpowers/plans/2026-12-15-qat-int8-hard-negative-training.md A2):
mean >= 0.99 and p1 >= 0.97 (the p1 bound is a starting estimate).
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import time

import numpy as np

from common import OnnxRunner, batch_images, chunks, read_manifest


def frame_paths(manifest: Path | None, directory: Path | None, limit: int | None) -> list[Path]:
    if manifest is not None:
        paths = [entry.path for entry in read_manifest(manifest)]
    elif directory is not None:
        paths = sorted(
            path
            for path in directory.rglob("*")
            if path.suffix.lower() in (".png", ".jpg", ".jpeg")
        )
    else:
        raise ValueError("pass a frame manifest or directory")
    if not paths:
        raise ValueError("no frames found")
    if limit and len(paths) > limit:
        step = len(paths) / limit
        paths = [paths[int(index * step)] for index in range(limit)]
    return paths


def embed(runner: OnnxRunner, paths: list[Path], batch_size: int) -> tuple[np.ndarray, float]:
    size = int(runner.input_shape[2])
    outputs = []
    started = time.perf_counter()
    for batch in chunks(paths, batch_size):
        outputs.append(runner.run(batch_images(batch, size)))
    elapsed_ms = (time.perf_counter() - started) * 1000.0
    return np.concatenate(outputs), elapsed_ms / len(paths)


def compare(
    reference: np.ndarray, candidate: np.ndarray, paths: list[Path], *, worst: int
) -> dict:
    if reference.shape != candidate.shape:
        raise ValueError(f"output shapes differ: {reference.shape} vs {candidate.shape}")
    cosine = (reference * candidate).sum(axis=1) / (
        np.linalg.norm(reference, axis=1) * np.linalg.norm(candidate, axis=1)
    )
    order = np.argsort(cosine, kind="stable")[:worst]
    return {
        "frames": int(cosine.size),
        "cosine": {
            "min": float(cosine.min()),
            "p1": float(np.quantile(cosine, 0.01)),
            "p5": float(np.quantile(cosine, 0.05)),
            "median": float(np.median(cosine)),
            "mean": float(cosine.mean()),
        },
        # File names only: reports may be committed; local paths must not leak.
        "worst_frames": [
            {"frame": paths[int(index)].name, "cosine": float(cosine[int(index)])}
            for index in order
        ],
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--frame-manifest", type=Path)
    source.add_argument("--frame-dir", type=Path)
    parser.add_argument("--limit", type=int)
    parser.add_argument("--batch-size", type=int, default=16)
    parser.add_argument("--intra-threads", type=int, default=1)
    parser.add_argument("--worst", type=int, default=20)
    parser.add_argument("--min-mean", type=float, default=0.99)
    parser.add_argument("--min-p1", type=float, default=0.97)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    paths = frame_paths(args.frame_manifest, args.frame_dir, args.limit)
    reference_runner = OnnxRunner(args.reference, "cpu", args.intra_threads)
    candidate_runner = OnnxRunner(args.candidate, "cpu", args.intra_threads)
    reference, reference_ms = embed(reference_runner, paths, args.batch_size)
    candidate, candidate_ms = embed(candidate_runner, paths, args.batch_size)
    report = compare(reference, candidate, paths, worst=args.worst)
    report["ms_per_frame"] = {
        # Same process, same threads, one pass: a smoke number, not the A4 speed gate.
        "reference": round(reference_ms, 3),
        "candidate": round(candidate_ms, 3),
    }
    report["gate"] = {
        "min_mean": args.min_mean,
        "min_p1": args.min_p1,
        "passed": report["cosine"]["mean"] >= args.min_mean
        and report["cosine"]["p1"] >= args.min_p1,
    }
    text = json.dumps(report, indent=2)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text, encoding="utf-8")
    print(text)
    return 0 if report["gate"]["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
