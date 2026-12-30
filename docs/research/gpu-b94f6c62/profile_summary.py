"""Read local eval run directories. Print metrics only, without paths or video IDs."""

import argparse
import json
import re
from collections import Counter
from datetime import datetime
from pathlib import Path


def summarize(log, metrics, score):
    hist = Counter()
    frames = profiles = 0
    wall = read = infer = 0.0
    passes = []
    ends = []
    for raw in log:
        line = re.sub(r"\x1b\[[0-9;]*m", "", raw).strip()
        if "GPU inference check passed" in line:
            passes.append(datetime.fromisoformat(line.split()[0].replace("Z", "+00:00")))
        if "dupesift_profile" not in line or "split-noref pipeline profile " not in line:
            continue
        fields = dict(re.findall(r"(\w+)=([^\s]+)", line))
        count = int(fields["inferred_frames"])
        batches = re.findall(r"(\d+):(\d+)/", fields["batch_hist"])
        if sum(int(size) * int(n) for size, n in batches) != count:
            raise ValueError("incomplete batch histogram")
        for size, n in batches:
            hist[int(size)] += int(n)
        if count:
            ends.append(datetime.fromisoformat(line.split()[0].replace("Z", "+00:00")))
        frames += count
        profiles += 1
        wall += float(fields["wall_ms"])
        read += float(fields["ffmpeg_read_wait_ms"])
        infer += float(fields["onnx_infer_ms"])
    if not frames or not wall:
        raise ValueError("no usable split-noref inference profiles")
    # Completion after preflight alone cannot identify the provider of a batch.
    before = sum(t < min(passes) for t in ends) if passes else None
    return {
        "idle_s": metrics["elapsed_to_idle_seconds"],
        "profiles": profiles,
        "frames": frames,
        "onnx_ms": round(infer, 3),
        "ms_per_frame": round(infer / frames, 4),
        "wall_ms": round(wall, 3),
        "read_wait_ms": round(read, 3),
        "read_wait_pct": round(100 * read / wall, 2),
        "batch_hist": dict(sorted(hist.items())),
        "probe_passes": len(passes),
        "profiles_with_frames": len(ends),
        "ended_before_first_pass": before,
        "all_ended_before_pass": before == len(ends) if passes else None,
        "positive_pairs": score["total_positives"],
        "negative_pairs": score["total_negatives"],
        "tp": score["detected_positives"],
        "fp": score["false_positives"],
        "has_both_classes": min(score["total_positives"], score["total_negatives"]) > 0,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", type=Path, nargs="+")
    args = parser.parse_args()
    for index, folder in enumerate(args.runs, 1):
        try:
            metrics = json.loads((folder / "metrics.json").read_bytes())
            score = json.loads((folder / "score.json").read_bytes())
            with (folder / "server.out.log").open(encoding="utf-8-sig") as log:
                row = summarize(log, metrics, score)
        except (OSError, ValueError, KeyError, IndexError, TypeError) as error:
            parser.error(f"run {index}: incomplete or invalid inputs ({type(error).__name__})")
        print(json.dumps({"run": index, **row}))


if __name__ == "__main__":
    main()
