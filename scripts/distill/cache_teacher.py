#!/usr/bin/env python3
"""Build resumable SSCD teacher embedding shards from an image JSONL manifest."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import time

import numpy as np

from common import (
    EMBEDDING_DIMS,
    PREPROCESS_VERSION,
    TEACHER_SIZE,
    OnnxRunner,
    batch_images,
    normalize_rows,
    read_manifest,
    sha256,
)


def write_json_atomic(path: Path, value: dict) -> None:
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, indent=2), encoding="utf-8")
    os.replace(temporary, path)


def shard_is_complete(path: Path, rows: int) -> bool:
    if not path.is_file():
        return False
    try:
        values = np.load(path, mmap_mode="r")
        return values.shape == (rows, EMBEDDING_DIMS) and np.isfinite(values).all()
    except (OSError, ValueError):
        return False


def save_npy_atomic(path: Path, values: np.ndarray) -> None:
    temporary = path.with_suffix(".npy.tmp")
    with temporary.open("wb") as stream:
        np.save(stream, np.asarray(values, dtype=np.float32), allow_pickle=False)
    os.replace(temporary, path)


def build_cache(args: argparse.Namespace) -> dict:
    manifest = args.manifest.resolve()
    entries = read_manifest(manifest)
    model = args.teacher_model.resolve()
    if not model.is_file():
        raise FileNotFoundError(model)
    args.cache_dir.mkdir(parents=True, exist_ok=True)
    model_hash = sha256(model)
    metadata_path = args.cache_dir / "metadata.json"
    metadata = {
        "format_version": 1,
        "manifest": str(manifest),
        "manifest_sha256": sha256(manifest),
        "model": str(model),
        "model_sha256": model_hash,
        "preprocessing_version": PREPROCESS_VERSION,
        "input_size": TEACHER_SIZE,
        "dims": EMBEDDING_DIMS,
        "shard_size": args.shard_size,
        "count": len(entries),
        "device": args.device,
    }
    if metadata_path.exists():
        previous = json.loads(metadata_path.read_text(encoding="utf-8"))
        for key in (
            "manifest_sha256",
            "model_sha256",
            "preprocessing_version",
            "input_size",
            "dims",
            "shard_size",
            "count",
        ):
            if previous.get(key) != metadata[key]:
                raise ValueError(f"teacher cache metadata differs for {key}")
    else:
        # Shards without metadata come from an unknown teacher; skipping them as complete
        # would mix their vectors into this cache.
        if any(args.cache_dir.glob("shard-*.npy")):
            raise ValueError(
                "teacher cache folder has shards but no metadata.json; use an empty folder"
            )
        write_json_atomic(metadata_path, metadata)

    runner = OnnxRunner(model, args.device, args.intra_threads)
    if runner.input_name != "input" or runner.input_shape[1:] != (3, TEACHER_SIZE, TEACHER_SIZE):
        raise ValueError(
            f"teacher contract differs: input={runner.input_name}{runner.input_shape}"
        )
    if runner.output_name != "output" or runner.output_shape[-1] != EMBEDDING_DIMS:
        raise ValueError(
            f"teacher contract differs: output={runner.output_name}{runner.output_shape}"
        )

    started = time.perf_counter()
    computed = 0
    skipped = 0
    for shard, start in enumerate(range(0, len(entries), args.shard_size)):
        end = min(start + args.shard_size, len(entries))
        destination = args.cache_dir / f"shard-{shard:05d}.npy"
        if shard_is_complete(destination, end - start):
            skipped += end - start
            print(json.dumps({"event": "cache-skip", "shard": shard, "rows": end - start}), flush=True)
            continue
        output = np.empty((end - start, EMBEDDING_DIMS), dtype=np.float32)
        for batch_start in range(start, end, args.batch_size):
            batch_end = min(batch_start + args.batch_size, end)
            batch = batch_images(
                [entry.path for entry in entries[batch_start:batch_end]], TEACHER_SIZE
            )
            embeddings = runner.run(batch)
            if embeddings.shape != (batch_end - batch_start, EMBEDDING_DIMS):
                raise ValueError(f"teacher returned unexpected shape {embeddings.shape}")
            output[batch_start - start : batch_end - start] = normalize_rows(embeddings)
            computed += batch_end - batch_start
            print(
                json.dumps(
                    {
                        "event": "teacher-batch",
                        "completed": batch_end,
                        "total": len(entries),
                        "elapsed_sec": round(time.perf_counter() - started, 2),
                    }
                ),
                flush=True,
            )
        save_npy_atomic(destination, output)

    metadata["completed_at"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    metadata["computed_rows"] = computed
    metadata["resumed_rows"] = skipped
    metadata["elapsed_sec"] = round(time.perf_counter() - started, 3)
    write_json_atomic(metadata_path, metadata)
    return metadata


def parse_args() -> argparse.Namespace:
    root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--cache-dir", type=Path, required=True)
    parser.add_argument(
        "--teacher-model",
        type=Path,
        default=root / "vendor/models/files/sscd_disc_mixup.onnx",
    )
    parser.add_argument("--device", choices=("auto", "cpu", "cuda", "directml"), default="auto")
    parser.add_argument("--batch-size", type=int, default=16)
    parser.add_argument("--shard-size", type=int, default=4096)
    parser.add_argument("--intra-threads", type=int, default=2)
    args = parser.parse_args()
    if args.batch_size < 1 or args.shard_size < 1:
        parser.error("--batch-size and --shard-size must be positive")
    return args


def main() -> int:
    metadata = build_cache(parse_args())
    print(json.dumps({"event": "complete", **metadata}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
