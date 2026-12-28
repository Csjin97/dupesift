#!/usr/bin/env python3
"""Stage a compatible student ONNX and model.json manifest for DUPESIFT_MODEL_DIR evaluation."""

from __future__ import annotations

import argparse
import json
import re
from pathlib import Path
import shutil

from common import EMBEDDING_DIMS, OnnxRunner, sha256

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_PCA_ID = "sscd_pca128_v2"
DEFAULT_PCA_FILE = REPO_ROOT / "vendor" / "models" / "sscd_pca128_v2.bin"
DEFAULT_PCA_DIMS = 128
DEFAULT_MEAN = [0.485, 0.456, 0.406]
DEFAULT_STD = [0.229, 0.224, 0.225]
MAX_INPUT_SIZE = 2048


def default_model_id(model_path: Path) -> str:
    stem = re.sub(r"[^A-Za-z0-9._-]+", "_", model_path.stem).replace("-", "_").strip("_")
    if not stem:
        raise ValueError(f"cannot derive model_id from filename: {model_path.name}")
    if not re.search(r"_v\d+$", stem):
        stem = f"{stem}_v1"
    return stem


def validate_model_id(field: str, value: str) -> str:
    if not value or any(ch.isspace() or ch in ("/", "\\") for ch in value):
        raise ValueError(f"{field} must be non-empty and contain no whitespace or slashes: {value!r}")
    return value


def extract_input_size(input_shape: tuple) -> int:
    if len(input_shape) != 4:
        raise ValueError(f"expected 4D NCHW input shape, got {input_shape}")
    channels, height, width = input_shape[1], input_shape[2], input_shape[3]
    if channels != 3:
        raise ValueError(f"expected 3 RGB channels in NCHW layout, got {input_shape}")
    if not isinstance(height, int) or not isinstance(width, int) or height != width:
        raise ValueError(f"expected static square spatial input (H == W), got {input_shape}")
    if height <= 0 or height > MAX_INPUT_SIZE:
        raise ValueError(f"input size {height} out of range 1..={MAX_INPUT_SIZE}")
    return height


def stage_model(
    model_path: Path,
    model_dir: Path,
    *,
    model_id: str | None = None,
    pca_file: Path | None = DEFAULT_PCA_FILE,
    pca_id: str = DEFAULT_PCA_ID,
    pca_dims: int = DEFAULT_PCA_DIMS,
    no_pca: bool = False,
) -> dict:
    model_path = model_path.resolve()
    if not model_path.is_file():
        raise FileNotFoundError(f"ONNX model not found: {model_path}")

    runner = OnnxRunner(model_path, "cpu")
    # The runtime binds tensors by the manifest's input/output names, so any
    # non-empty graph names are valid; only the shapes are part of the contract.
    if (
        not runner.input_name
        or len(runner.input_shape) != 4
        or not runner.output_name
        or len(runner.output_shape) != 2
        or runner.output_shape[-1] != EMBEDDING_DIMS
    ):
        raise ValueError(
            f"model is not a precise scan ONNX candidate: "
            f"input={runner.input_name}{runner.input_shape}, "
            f"output={runner.output_name}{runner.output_shape}"
        )

    input_size = extract_input_size(runner.input_shape)
    resolved_model_id = validate_model_id("model_id", model_id or default_model_id(model_path))

    model_dir.mkdir(parents=True, exist_ok=True)
    destination = model_dir / model_path.name
    if destination.resolve() != model_path:
        shutil.copy2(model_path, destination)
    onnx_digest = sha256(destination)

    pca_spec: dict | None = None
    if not no_pca:
        if pca_file is None or not pca_file.is_file():
            raise FileNotFoundError(f"PCA binary not found: {pca_file}")
        resolved_pca_id = validate_model_id("pca.id", pca_id)
        if pca_dims <= 0 or pca_dims % 8 != 0 or pca_dims > EMBEDDING_DIMS:
            raise ValueError(
                f"pca.dims {pca_dims} must be a positive multiple of 8 and <= {EMBEDDING_DIMS}"
            )
        pca_dest = model_dir / pca_file.name
        if pca_dest.resolve() != pca_file.resolve():
            shutil.copy2(pca_file, pca_dest)
        pca_spec = {
            "id": resolved_pca_id,
            "file": pca_dest.name,
            "sha256": sha256(pca_dest),
            "dims": pca_dims,
        }

    manifest = {
        "schema_version": 1,
        "model_id": resolved_model_id,
        "onnx_file": destination.name,
        "onnx_sha256": onnx_digest,
        "input": {
            "name": runner.input_name,
            "size": input_size,
            "layout": "nchw",
            "mean": DEFAULT_MEAN,
            "std": DEFAULT_STD,
        },
        "output": {
            "name": runner.output_name,
            "dims": int(runner.output_shape[-1]),
        },
        "pca": pca_spec,
    }
    (model_dir / "model.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
    )
    return manifest


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Stage a student ONNX model and model.json manifest for DUPESIFT_MODEL_DIR."
    )
    parser.add_argument("--model", type=Path, required=True)
    parser.add_argument("--model-dir", type=Path, required=True)
    parser.add_argument("--model-id", default=None)
    parser.add_argument("--pca-file", type=Path, default=DEFAULT_PCA_FILE)
    parser.add_argument("--pca-id", default=DEFAULT_PCA_ID)
    parser.add_argument("--pca-dims", type=int, default=DEFAULT_PCA_DIMS)
    parser.add_argument("--no-pca", action="store_true")
    args = parser.parse_args()

    manifest = stage_model(
        args.model,
        args.model_dir,
        model_id=args.model_id,
        pca_file=None if args.no_pca else args.pca_file,
        pca_id=args.pca_id,
        pca_dims=args.pca_dims,
        no_pca=args.no_pca,
    )
    print(json.dumps(manifest, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
