#!/usr/bin/env python3
"""Create a small deterministic image manifest; no external dataset download."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import random

from PIL import Image, ImageDraw


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--shots", type=int, default=10)
    parser.add_argument("--frames-per-shot", type=int, default=24)
    parser.add_argument("--seed", type=int, default=20261124)
    args = parser.parse_args()
    if args.shots < 1 or args.frames_per_shot < 1:
        parser.error("--shots and --frames-per-shot must be positive")
    rng = random.Random(args.seed)
    args.output_dir.mkdir(parents=True, exist_ok=True)
    manifest = []
    for shot in range(args.shots):
        color = tuple(rng.randint(20, 220) for _ in range(3))
        for second in range(args.frames_per_shot):
            image = Image.new("RGB", (384, 256), color)
            draw = ImageDraw.Draw(image)
            x = (second * 11) % 260
            draw.rectangle((x, 24 + second * 3 % 90, x + 90, 160), fill=(255, 210, 80))
            draw.ellipse((280 - second, 40 + second, 350, 110 + second), fill=(40, 80, 210))
            draw.text((12, 12), f"shot={shot} frame={second}", fill=(255, 255, 255))
            name = f"shot-{shot:03d}-second-{second:03d}.jpg"
            destination = args.output_dir / name
            image.save(destination, quality=88)
            manifest.append(
                {
                    "id": f"shot-{shot:03d}-{second:03d}",
                    "path": name,
                    "shot": f"shot-{shot:03d}",
                    "time_sec": second,
                }
            )
    manifest_path = args.output_dir / "manifest.jsonl"
    manifest_path.write_text(
        "".join(json.dumps(row) + "\n" for row in manifest), encoding="utf-8"
    )
    print(json.dumps({"manifest": str(manifest_path), "images": len(manifest)}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
