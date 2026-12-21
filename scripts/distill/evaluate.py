#!/usr/bin/env python3
"""Evaluate a student against its teacher and the existing pair/FPR protocols."""

from __future__ import annotations

import argparse
import importlib.util
import json
from pathlib import Path
import numpy as np

from common import EMBEDDING_DIMS, OnnxRunner, batch_images, normalize_rows, read_manifest
from data import TeacherCache


def distribution(values: np.ndarray) -> dict[str, float]:
    return {
        "count": int(values.size),
        "min": float(np.min(values)),
        "p5": float(np.quantile(values, 0.05)),
        "median": float(np.median(values)),
        "mean": float(np.mean(values)),
        "p95": float(np.quantile(values, 0.95)),
        "max": float(np.max(values)),
    }


def score_summary(helper, labels: list[int], scores: list[float]) -> dict:
    if 1 not in labels or 0 not in labels:
        return {
            "auc": None,
            "zero_fpr_operating_point": {
                "threshold": None,
                "tpr": None,
                "fpr": None,
            },
            "pairs": len(labels),
            "evaluable": False,
        }
    threshold = helper.threshold_at_fpr(labels, scores, 0.0)
    return {
        "auc": helper.roc_auc(labels, scores),
        "zero_fpr_operating_point": helper.operating_point(labels, scores, threshold),
        "pairs": len(labels),
        "evaluable": True,
    }


def candidate_helpers(repo_root: Path):
    path = repo_root / "scripts/measure-student-backbones.py"
    spec = importlib.util.spec_from_file_location("dupesift_measure_student_backbones", path)
    if spec is None or spec.loader is None:
        raise ImportError(path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def evaluate_cosine(
    manifest: Path,
    cache_dir: Path,
    student: Path,
    *,
    device: str,
    batch_size: int,
    max_images: int | None,
) -> dict:
    entries = read_manifest(manifest)
    if max_images:
        entries = entries[:max_images]
    cache = TeacherCache(cache_dir, manifest)
    runner = OnnxRunner(student, device)
    input_size = runner.input_shape[2]
    if (
        runner.input_name != "input"
        or runner.input_shape[1] != 3
        or runner.input_shape[3] != input_size
        or runner.output_name != "output"
        or runner.output_shape[-1] != EMBEDDING_DIMS
    ):
        raise ValueError("student ONNX does not match the precise descriptor contract")
    values = np.empty(len(entries), dtype=np.float32)
    for start in range(0, len(entries), batch_size):
        end = min(start + batch_size, len(entries))
        output = normalize_rows(
            runner.run(batch_images([entry.path for entry in entries[start:end]], input_size))
        )
        teacher = normalize_rows(np.stack([cache[index] for index in range(start, end)]))
        values[start:end] = np.einsum("ij,ij->i", output, teacher)
    cache.close()
    return {
        "images": len(entries),
        "input_size": input_size,
        "student_provider": runner.provider,
        "teacher_student_cosine": distribution(values),
    }


def run_pair_tests(args: argparse.Namespace, helper) -> dict:
    ffprobe = args.ffmpeg_dir / ("ffprobe.exe" if __import__("os").name == "nt" else "ffprobe")
    ffmpeg = args.ffmpeg_dir / ("ffmpeg.exe" if __import__("os").name == "nt" else "ffmpeg")
    teacher = OnnxRunner(args.teacher_model, args.device)
    student = OnnxRunner(args.student_model, args.device)
    out: dict[str, object] = {"pair_auc": {}, "synthetic_negatives": {}}

    if args.real_root:
        vcsl_gt = json.loads(
            (args.real_root / "vcsl/ground_truth.json").read_text(encoding="utf-8")
        )
        fivr_gt = json.loads(
            (args.real_root / "fivr/ground_truth.json").read_text(encoding="utf-8")
        )
        vcsl_split = json.loads(
            (args.repo_root / "crates/dupesift-membench/splits/vcsl_splits.json").read_text()
        )
        fivr_split = json.loads(
            (args.repo_root / "crates/dupesift-membench/splits/fivr_splits.json").read_text()
        )
        pairs = helper.vcsl_pairs(vcsl_gt, vcsl_split, args.real_root / "vcsl/videos")
        pairs.extend(helper.fivr_pairs(fivr_gt, fivr_split, args.real_root / "fivr/videos"))
        if not pairs:
            raise ValueError("real-data pair test found no held-out pairs")
        helper.populate_unaligned_times(pairs, ffprobe)
        labels = [pair["label"] for pair in pairs]
        for name, runner in (("teacher", teacher), ("student", student)):
            frames, lookup = helper.extract_pair_frames(pairs, ffmpeg, runner.input_shape[2])
            embeddings = normalize_rows(
                np.concatenate(
                    [
                        runner.run(frames[start : start + args.batch_size])
                        for start in range(0, len(frames), args.batch_size)
                    ]
                )
            )
            scores = helper.pair_scores(pairs, embeddings, lookup)
            out["pair_auc"][name] = {
                **score_summary(helper, labels, scores),
                "dataset_counts": {
                    dataset: sum(pair["dataset"] == dataset for pair in pairs)
                    for dataset in sorted({pair["dataset"] for pair in pairs})
                },
                "per_dataset": {
                    dataset: score_summary(
                        helper,
                        [
                            label
                            for pair, label in zip(pairs, labels)
                            if pair["dataset"] == dataset
                        ],
                        [
                            score
                            for pair, score in zip(pairs, scores)
                            if pair["dataset"] == dataset
                        ],
                    )
                    for dataset in sorted({pair["dataset"] for pair in pairs})
                },
            }

    if args.synthetic_dir:
        sets = helper.synthetic_negative_pairs(
            args.synthetic_dir / "manifest.tsv", args.synthetic_dir
        )
        for category, pairs in sets.items():
            helper.populate_unaligned_times(pairs, ffprobe)
            models = {}
            for name, runner in (("teacher", teacher), ("student", student)):
                frames, lookup = helper.extract_pair_frames(
                    pairs, ffmpeg, runner.input_shape[2]
                )
                embeddings = normalize_rows(
                    np.concatenate(
                        [
                            runner.run(frames[start : start + args.batch_size])
                            for start in range(0, len(frames), args.batch_size)
                        ]
                    )
                )
                scores = helper.pair_scores(pairs, embeddings, lookup)
                models[name] = helper.score_distribution(scores, 0.64)
            out["synthetic_negatives"][category] = {"models": models}
    return out


def parse_args() -> argparse.Namespace:
    root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--teacher-cache", type=Path, required=True)
    parser.add_argument("--student-model", type=Path, required=True)
    parser.add_argument(
        "--teacher-model",
        type=Path,
        default=root / "vendor/models/files/sscd_disc_mixup.onnx",
    )
    parser.add_argument("--output", type=Path)
    parser.add_argument("--device", choices=("auto", "cpu", "cuda", "directml"), default="auto")
    parser.add_argument("--batch-size", type=int, default=16)
    parser.add_argument("--max-cosine-images", type=int)
    parser.add_argument("--real-root", type=Path)
    parser.add_argument("--synthetic-dir", type=Path)
    parser.add_argument(
        "--ffmpeg-dir", type=Path, default=root / "vendor/ffmpeg/windows-x86_64"
    )
    parser.add_argument("--repo-root", type=Path, default=root)
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    report = {
        "cosine": evaluate_cosine(
            args.manifest,
            args.teacher_cache,
            args.student_model,
            device=args.device,
            batch_size=args.batch_size,
            max_images=args.max_cosine_images,
        )
    }
    if args.real_root or args.synthetic_dir:
        report["pair_tests"] = run_pair_tests(args, candidate_helpers(args.repo_root))
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({"event": "complete", **report}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
