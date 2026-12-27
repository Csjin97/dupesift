"""Compare 1 Hz sequences without reading cross-video pairs or labels.

Use --frames ROOT --onnx NAME=FILE for a folder per held-out video,
or --db NAME=FILE for frozen scoring snapshots. Repeat model arguments.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sqlite3

import numpy as np

WINDOW = 12
VOTES = 10
THETA = 0.70


def measure(rows: np.ndarray) -> tuple[float, float] | None:
    if rows.ndim != 2 or not np.isfinite(rows).all():
        raise ValueError("expected finite frame vectors")
    if len(rows) < 2 * WINDOW:
        return None
    norms = np.linalg.norm(rows, axis=1, keepdims=True)
    if np.any(norms <= 0):
        raise ValueError("zero embedding")
    x = rows / norms
    hits = total = 0
    # One diagonal at a time. A window and its shifted copy cannot overlap.
    for lag in range(WINDOW, len(x) - WINDOW + 1):
        matches = np.einsum("ij,ij->i", x[:-lag], x[lag:]) >= THETA
        prefix = np.cumsum(np.r_[0, matches])
        counts = prefix[WINDOW:] - prefix[:-WINDOW]
        hits += int(np.count_nonzero(counts >= VOTES))
        total += len(counts)
    adjacent = np.einsum("ij,ij->i", x[:-1], x[1:])
    return hits / total, float(np.mean(adjacent >= THETA))


def snapshot(path: Path):
    # Only completed offline snapshots. Never open a live service database.
    db = sqlite3.connect(path.resolve().as_uri() + "?mode=ro&immutable=1", uri=True)
    try:
        for name, blob, dims, scale in db.execute(
            "SELECT path, blob, dims, scale FROM files "
            "JOIN learned_embeddings ON file_id = files.id ORDER BY path"
        ):
            yield name, np.frombuffer(blob, np.int8).reshape(-1, dims).astype(np.float32) * scale
    finally:
        db.close()


def infer(model: Path, root: Path, device: str):
    from common import OnnxRunner, batch_images, chunks

    runner = OnnxRunner(model, device)
    size = runner.input_shape[-1]
    if not isinstance(size, int) or runner.input_shape[-2] != size:
        raise ValueError("expected fixed square ONNX input")
    for directory in sorted(p for p in root.iterdir() if p.is_dir()):
        files = sorted(p for p in directory.iterdir() if p.suffix.lower() in {".jpg", ".png", ".jpeg"})
        if not files:
            raise ValueError("empty sequence directory")
        batch = runner.input_shape[0]
        if isinstance(batch, int) and batch != 1:
            raise ValueError("use dynamic batch or batch one")
        outputs = [runner.run(batch_images(part, size))
                   for part in chunks(files, 1 if batch == 1 else 32)]
        yield directory.name, np.concatenate(outputs)


def report(sources: dict) -> dict:
    results = {}
    reference = None
    per_video = {}
    for label, sequences in sources.items():
        lengths = {}
        scores = {}
        for key, rows in sequences:
            if key in lengths:
                raise ValueError("duplicate video, use a single model per input")
            lengths[key] = len(rows)
            value = measure(rows)
            if value is not None:
                scores[key] = value
        if not scores:
            raise ValueError("need at least one sequence with 24 frames")
        if reference is not None and lengths != reference:
            raise ValueError("different video sets or frame counts")
        reference = lengths
        collision, adjacent = np.asarray([scores[k] for k in sorted(scores)]).T
        per_video[label] = collision
        results[label] = dict(collision=float(collision.mean()), adjacent=float(adjacent.mean()),
                              used=len(scores), skipped=len(lengths) - len(scores))
    order = sorted(results, key=lambda k: results[k]["collision"])
    intervals = []
    for a, b in zip(order, order[1:]):
        delta = per_video[b] - per_video[a]
        rng = np.random.default_rng(0)
        draws = [rng.choice(delta, size=len(delta)).mean() for _ in range(2000)]
        intervals.append(dict(better=a, worse=b, delta95=np.quantile(draws, [0.025, 0.975]).tolist()))
    return dict(models=results, order=order, paired_video_bootstrap=intervals)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--db", action="append", metavar="NAME=PATH")
    group.add_argument("--onnx", action="append", metavar="NAME=PATH")
    parser.add_argument("--frames", type=Path)
    parser.add_argument("--device", default="cpu")
    parser.add_argument("--expect", nargs="+", help="expected increasing collision order")
    args = parser.parse_args()
    if bool(args.frames) != bool(args.onnx):
        parser.error("--frames and --onnx must be used together")
    sources = {}
    for spec in args.db or args.onnx:
        name, _, path = spec.partition("=")
        if not name or not path or name in sources:
            parser.error("expected unique NAME=PATH")
        sources[name] = (snapshot(Path(path)) if args.db else
                         infer(Path(path), args.frames, args.device))
    result = report(sources)
    print(json.dumps(result, indent=2))
    if args.expect and (args.expect != result["order"] or
                        len({m["collision"] for m in result["models"].values()}) != len(sources)):
        raise SystemExit("unexpected ranking or tie")


if __name__ == "__main__":
    main()
