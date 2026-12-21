#!/usr/bin/env python3
"""Model-only inference speed of student ONNX models (QAT gates A4-1/2/3).

Frames are decoded and preprocessed once, outside the timed loop, so the
numbers are ONNX Runtime time only. Each (model, device, threads, batch)
configuration runs warm-up passes, then timed passes over the same frames;
the report keeps the median and best ms per frame.

Every configuration's embeddings are also compared with the same model on
CPU (first thread count, batch 1), so a GPU execution provider that silently
computes something else (or falls back) shows up as a cosine drop.

This is the model share of the A4 gate, not the gate itself: the gate is the
product first-scan wall time with learned matching ON
(docs/superpowers/plans/2026-12-15-qat-int8-hard-negative-training.md A4).
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import platform
import statistics
import time

import numpy as np

from common import OnnxRunner, batch_images
from compare_models import frame_paths


def parse_int_list(text: str) -> list[int]:
    values = [int(part) for part in text.split(",") if part.strip()]
    if not values or any(value < 1 for value in values):
        raise argparse.ArgumentTypeError(f"expected positive integers: {text!r}")
    return values


def cosine_stats(reference: np.ndarray, candidate: np.ndarray) -> dict:
    if reference.shape != candidate.shape:
        raise ValueError(f"output shapes differ: {reference.shape} vs {candidate.shape}")
    cosine = (reference * candidate).sum(axis=1) / (
        np.linalg.norm(reference, axis=1) * np.linalg.norm(candidate, axis=1)
    )
    return {"min": float(cosine.min()), "mean": float(cosine.mean())}


def time_summary(pass_ms: list[float], frames: int) -> dict:
    per_frame = [value / frames for value in pass_ms]
    return {
        "median_ms_per_frame": round(statistics.median(per_frame), 4),
        "best_ms_per_frame": round(min(per_frame), 4),
        "passes": len(per_frame),
    }


def run_passes(runner: OnnxRunner, batches: list[np.ndarray], warmup: int, repeats: int):
    for _ in range(warmup):
        for batch in batches:
            runner.run(batch)
    timings = []
    outputs = None
    for _ in range(repeats):
        started = time.perf_counter()
        current = [runner.run(batch) for batch in batches]
        timings.append((time.perf_counter() - started) * 1000.0)
        if outputs is None:
            outputs = np.concatenate(current)
    return timings, outputs


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", type=Path, action="append", required=True)
    parser.add_argument("--frame-dir", type=Path, required=True)
    parser.add_argument("--limit", type=int, default=256)
    parser.add_argument("--devices", default="cpu")
    parser.add_argument("--batch-sizes", type=parse_int_list, default=[1, 8, 16])
    parser.add_argument("--threads", type=parse_int_list, default=[1, 4, 8])
    parser.add_argument("--warmup", type=int, default=1)
    parser.add_argument("--repeats", type=int, default=5)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()

    import onnxruntime as ort

    paths = frame_paths(None, args.frame_dir, args.limit)
    devices = [part.strip() for part in args.devices.split(",") if part.strip()]
    report = {
        "frames": len(paths),
        "processor": platform.processor(),
        "onnxruntime": ort.__version__,
        "available_providers": ort.get_available_providers(),
        "results": [],
    }
    for model in args.model:
        probe = OnnxRunner(model, "cpu", args.threads[0])
        size = int(probe.input_shape[2])
        images = batch_images(paths, size)
        # Reference is always CPU batch 1, even when --devices has no cpu: a GPU EP's
        # own batch-1 output is not a reference (QDQ on CUDA differs across batch sizes).
        baseline = np.concatenate([probe.run(images[index : index + 1]) for index in range(len(images))])
        for device in devices:
            thread_counts = args.threads if device == "cpu" else [args.threads[0]]
            for threads in thread_counts:
                try:
                    runner = OnnxRunner(model, device, threads)
                except (RuntimeError, ValueError) as error:
                    report["results"].append(
                        {"model": model.name, "device": device, "error": str(error)}
                    )
                    break
                providers = runner.session.get_providers()
                for batch_size in args.batch_sizes:
                    batches = [
                        images[start : start + batch_size]
                        for start in range(0, len(images), batch_size)
                    ]
                    timings, outputs = run_passes(runner, batches, args.warmup, args.repeats)
                    entry = {
                        "model": model.name,
                        "device": device,
                        "providers": providers,
                        "threads": threads,
                        "batch_size": batch_size,
                        **time_summary(timings, len(paths)),
                        "cosine_vs_cpu_first": cosine_stats(baseline, outputs),
                    }
                    report["results"].append(entry)
                    print(json.dumps(entry), flush=True)
    text = json.dumps(report, indent=2)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
