#!/usr/bin/env python3
"""Summarize scripts/research/measure-shared-decode.ps1 CSV output."""

from __future__ import annotations

import argparse
import csv
import json
import statistics
from pathlib import Path
from typing import Any


MODES = (
    "baseline",
    "split-full",
    "split-noref",
    "rgb-derived",
    "audio-baseline",
    "audio-split-full",
)


def corpus(row: dict[str, str]) -> str:
    path = row["path"].replace("/", "\\").lower()
    if "\\vcsl\\" in path:
        return "vcsl"
    if "\\fivr\\" in path:
        return "fivr"
    if "\\shared-decode-p1-hd\\" in path:
        return "hd"
    return "other"


def number(value: str) -> float | None:
    try:
        return float(value)
    except (TypeError, ValueError):
        return None


def truth(value: str) -> bool | None:
    lowered = value.lower()
    if lowered == "true":
        return True
    if lowered == "false":
        return False
    return None


def mean(values: list[float]) -> float | None:
    return sum(values) / len(values) if values else None


def median(values: list[float]) -> float | None:
    return statistics.median(values) if values else None


def packed(value: str) -> dict[str, Any] | None:
    return json.loads(value) if value else None


def parity_summary(rows: list[dict[str, str]], branch: str) -> dict[str, Any]:
    deduped: dict[str, dict[str, str]] = {}
    for row in rows:
        deduped.setdefault(row["path"], row)
    rows = list(deduped.values())
    frame_values = [
        number(row[f"{branch}_mismatched_frames"])
        for row in rows
        if number(row[f"{branch}_mismatched_frames"]) is not None
    ]
    max_values = [
        number(row[f"{branch}_max_abs_diff"])
        for row in rows
        if number(row[f"{branch}_max_abs_diff"]) is not None
    ]
    parity_values = [
        truth(row[f"{branch}_byte_parity"])
        for row in rows
        if truth(row[f"{branch}_byte_parity"]) is not None
    ]
    return {
        "files_with_parity_data": len(parity_values),
        "files_byte_identical": sum(value is True for value in parity_values),
        "total_mismatched_frames": int(sum(frame_values)),
        "max_mismatched_frames_in_file": int(max(frame_values)) if frame_values else None,
        "max_abs_diff": int(max(max_values)) if max_values else None,
    }


def timing_summary(rows: list[dict[str, str]]) -> dict[str, Any]:
    by_file: dict[str, list[dict[str, str]]] = {}
    for row in rows:
        by_file.setdefault(row["path"], []).append(row)
    file_wall = [
        mean([number(row["wall_s"]) for row in file_rows if number(row["wall_s"]) is not None])
        for file_rows in by_file.values()
    ]
    file_cpu = [
        mean([number(row["cpu_s"]) for row in file_rows if number(row["cpu_s"]) is not None])
        for file_rows in by_file.values()
    ]
    file_reads = [
        mean([number(row["read_bytes"]) for row in file_rows if number(row["read_bytes"]) is not None])
        for file_rows in by_file.values()
    ]
    peaks = [
        number(row["peak_working_set_bytes"])
        for row in rows
        if number(row["peak_working_set_bytes"]) is not None
    ]
    writes = [
        number(row["write_bytes"])
        for row in rows
        if number(row["write_bytes"]) is not None
    ]
    return {
        "files": len(by_file),
        "measurement_rows": len(rows),
        "total_wall_s_one_round_mean": sum(value for value in file_wall if value is not None),
        "median_file_wall_s": median([value for value in file_wall if value is not None]),
        "total_cpu_s_one_round_mean": sum(value for value in file_cpu if value is not None),
        "median_file_cpu_s": median([value for value in file_cpu if value is not None]),
        "total_read_bytes_one_round_mean": int(sum(value for value in file_reads if value is not None)),
        "peak_working_set_bytes": int(max(peaks)) if peaks else None,
        "median_write_bytes": int(median(writes)) if writes else None,
        "gray_frames_one_round": sum(
            int(first["gray_frames"]) for first in (file_rows[0] for file_rows in by_file.values())
        ),
        "rgb_frames_one_round": sum(
            int(first["rgb_frames"]) for first in (file_rows[0] for file_rows in by_file.values())
        ),
    }


def timestamp_summary(rows: list[dict[str, str]]) -> dict[str, Any]:
    deduped: dict[str, dict[str, str]] = {}
    for row in rows:
        if row["rgb_timestamp_shift"]:
            deduped.setdefault(row["path"], row)
    parsed = [packed(row["rgb_timestamp_shift"]) for row in deduped.values()]
    if not parsed:
        return {}
    medians = [item["median_seconds"] for item in parsed if item.get("median_seconds") is not None]
    minima = [item["min_seconds"] for item in parsed if item.get("min_seconds") is not None]
    maxima = [item["max_seconds"] for item in parsed if item.get("max_seconds") is not None]
    return {
        "files": len(parsed),
        "mismatched_frames": sum(int(item["mismatched_frames"]) for item in parsed),
        "matched_source_shifts": sum(int(item["matched_shifts"]) for item in parsed),
        "min_shift_s": min(minima) if minima else None,
        "median_of_file_medians_s": median(medians),
        "max_shift_s": max(maxima) if maxima else None,
    }


def cosine_summary(rows: list[dict[str, str]]) -> dict[str, Any]:
    deduped: dict[str, dict[str, str]] = {}
    for row in rows:
        if row["embedding_cosine"]:
            deduped.setdefault(row["path"], row)
    parsed = [packed(row["embedding_cosine"]) for row in deduped.values()]
    if not parsed:
        return {}
    means = [item["mean"] for item in parsed if item.get("mean") is not None]
    minima = [item["min"] for item in parsed if item.get("min") is not None]
    p05 = [item["p05"] for item in parsed if item.get("p05") is not None]
    medians = [item["median"] for item in parsed if item.get("median") is not None]
    return {
        "files": len(parsed),
        "frames": sum(int(item["compared"]) for item in parsed),
        "mean_of_file_means": mean(means),
        "minimum": min(minima) if minima else None,
        "p05_of_file_p05_minimum": min(p05) if p05 else None,
        "median_of_file_medians": median(medians),
        "per_file": [
            {
                "path": row["path"],
                **packed(row["embedding_cosine"]),
            }
            for row in deduped.values()
        ],
    }


def audio_cost_summary(
    rows: list[dict[str, str]], base_mode: str = "split-full"
) -> dict[str, Any]:
    audio: dict[str, dict[str, str]] = {}
    base: dict[str, dict[str, str]] = {}
    for row in rows:
        if row["mode"] == "audio-split-full":
            audio.setdefault(row["path"], row)
        elif row["mode"] == base_mode:
            base.setdefault(row["path"], row)
    paired = [(base[path], audio[path]) for path in sorted(audio.keys() & base.keys())]
    if not paired:
        return {}
    wall = [float(with_audio["wall_s"]) - float(without["wall_s"]) for without, with_audio in paired]
    cpu = [float(with_audio["cpu_s"]) - float(without["cpu_s"]) for without, with_audio in paired]
    peak = [
        int(with_audio["peak_working_set_bytes"]) - int(without["peak_working_set_bytes"])
        for without, with_audio in paired
    ]
    reads = [
        int(with_audio["read_bytes"]) - int(without["read_bytes"])
        for without, with_audio in paired
    ]
    return {
        "paired_files": len(paired),
        "wall_delta_s_total": sum(wall),
        "wall_delta_s_median": median(wall),
        "cpu_delta_s_total": sum(cpu),
        "cpu_delta_s_median": median(cpu),
        "peak_delta_bytes": max(peak),
        "read_delta_bytes": sum(reads),
    }


def summarize(rows: list[dict[str, str]], name: str) -> dict[str, Any]:
    result: dict[str, Any] = {"corpus": name}
    for mode in MODES:
        selected = [row for row in rows if row["mode"] == mode]
        if not selected:
            continue
        mode_result = timing_summary(selected)
        if mode.startswith("split") or mode == "rgb-derived":
            parity_rows = [row for row in selected if row["gray_mismatched_frames"] or row["rgb_mismatched_frames"]]
            mode_result["gray"] = parity_summary(parity_rows, "gray")
            mode_result["rgb"] = parity_summary(parity_rows, "rgb")
        if mode == "split-noref":
            mode_result["rgb_timestamp_shift"] = timestamp_summary(selected)
            mode_result["embedding_cosine"] = cosine_summary(selected)
        if mode.startswith("audio-"):
            audio_pairs = [row for row in selected if row["audio_sha256"]]
            mode_result["audio_sha256"] = sorted({row["audio_sha256"] for row in audio_pairs})
            mode_result["audio_parity_true"] = sum(row["audio_parity"].lower() == "true" for row in audio_pairs)
            mode_result["audio_samples"] = len(audio_pairs)
        result[mode] = mode_result
    result["audio_ride_along_vs_split_full"] = audio_cost_summary(rows)
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--csv", type=Path, required=True)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    with args.csv.open("r", encoding="utf-8-sig", newline="") as stream:
        rows = list(csv.DictReader(stream))
    result = {
        "input_csv": str(args.csv),
        "files": len({row["path"] for row in rows}),
        "rows": len(rows),
        "corpora": [
            summarize(rows, "all"),
            *[
                summarize([row for row in rows if corpus(row) == name], name)
                for name in ("vcsl", "fivr", "hd")
            ],
        ],
    }
    text = json.dumps(result, indent=2, ensure_ascii=False)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text + "\n", encoding="utf-8")
    print(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
