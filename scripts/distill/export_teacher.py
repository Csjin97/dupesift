#!/usr/bin/env python3
"""Export the SSCD disc_mixup TorchScript teacher to the ONNX file the kit expects.

Upstream publishes TorchScript only, and the pinned ONNX mirror is gone. The
re-exported bytes differ from the old pin (6CF786F4...); the teacher cache keys
on the file's SHA-256, so every machine must use the same export. The export is
checked against the TorchScript model before it is written.
"""

from __future__ import annotations

import argparse
from pathlib import Path

import numpy as np
import onnxruntime as ort
import torch

from common import EMBEDDING_DIMS, sha256

TORCHSCRIPT_SHA256 = "9f26bd4c848cc19b73d2ae92eea6e04886f61a7b764ceb7a13aeee62e6a6db56"
INPUT_SIZE = 320


def main() -> None:
    root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--torchscript",
        type=Path,
        default=root / "data/eval/models/sscd_disc_mixup.torchscript.pt",
    )
    parser.add_argument(
        "--output", type=Path, default=root / "vendor/models/files/sscd_disc_mixup.onnx"
    )
    parser.add_argument("--opset", type=int, default=17)
    args = parser.parse_args()

    digest = sha256(args.torchscript).lower()
    if digest != TORCHSCRIPT_SHA256:
        raise SystemExit(f"TorchScript SHA-256 mismatch: {digest}")

    model = torch.jit.load(str(args.torchscript), map_location="cpu").eval()
    sample = torch.randn(4, 3, INPUT_SIZE, INPUT_SIZE, generator=torch.Generator().manual_seed(7))
    with torch.no_grad():
        reference = model(sample).numpy()
    if reference.shape != (4, EMBEDDING_DIMS):
        raise SystemExit(f"unexpected teacher output shape {reference.shape}")

    args.output.parent.mkdir(parents=True, exist_ok=True)
    partial = args.output.with_suffix(".onnx.part")
    torch.onnx.export(
        model,
        (sample,),
        str(partial),
        input_names=["input"],
        output_names=["output"],
        dynamic_axes={"input": {0: "batch"}, "output": {0: "batch"}},
        opset_version=args.opset,
        dynamo=False,
    )

    session = ort.InferenceSession(str(partial), providers=["CPUExecutionProvider"])
    exported = session.run(["output"], {"input": sample.numpy()})[0]
    cosine = np.sum(reference * exported, axis=1) / (
        np.linalg.norm(reference, axis=1) * np.linalg.norm(exported, axis=1)
    )
    max_abs = float(np.max(np.abs(reference - exported)))
    if float(cosine.min()) < 0.99999 or max_abs > 1e-3:
        partial.unlink()
        raise SystemExit(f"export mismatch: min cosine {cosine.min():.7f}, max abs {max_abs:.2e}")

    partial.replace(args.output)
    print(f"wrote {args.output}")
    print(f"sha256 {sha256(args.output)}")
    print(f"min cosine {cosine.min():.7f}, max abs {max_abs:.2e}")


if __name__ == "__main__":
    main()
