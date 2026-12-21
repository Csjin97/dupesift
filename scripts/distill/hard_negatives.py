#!/usr/bin/env python3
"""Mine same-source hard negatives from the cached teacher descriptors.

A hard negative is a frame from the same source video (`shot`) or the same
series (optional manifest field `series`) that the teacher scores as similar
although it is a different moment: the "same studio, same speaker, different
segment" false positives of the product. Pairs closer than `--min-gap-sec` in
the same video are never negatives (they are the temporal positives' domain),
and pairs above `--max-teacher-cosine` are treated as true repeats (recurring
intros, static title cards) and skipped instead of pushed apart.

Output JSONL rows: {"anchor": id, "negative": id, "teacher_cosine": float,
"relation": "same_shot" | "same_series"}. `train.py --hard-negatives` reads it.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import Sequence

import numpy as np

from common import ManifestEntry, normalize_rows, read_jsonl, read_manifest
from data import TeacherCache


def candidate_groups(entries: Sequence[ManifestEntry]) -> dict[str, list[int]]:
    """Group indexes by series when present, otherwise by shot."""
    groups: dict[str, list[int]] = {}
    for index, entry in enumerate(entries):
        series = entry.metadata.get("series")
        key = f"series:{series}" if series else f"shot:{entry.shot}"
        groups.setdefault(key, []).append(index)
    return groups


def is_negative_relation(
    first: ManifestEntry, second: ManifestEntry, *, min_gap_sec: float
) -> str | None:
    if first.shot == second.shot:
        if abs(first.time_sec - second.time_sec) >= min_gap_sec:
            return "same_shot"
        return None
    series = first.metadata.get("series")
    if series and series == second.metadata.get("series"):
        return "same_series"
    return None


def mine(
    entries: Sequence[ManifestEntry],
    teacher: np.ndarray,
    *,
    min_gap_sec: float,
    min_teacher_cosine: float,
    max_teacher_cosine: float,
    per_anchor: int,
    chunk_rows: int = 1024,
) -> list[dict]:
    if teacher.shape[0] != len(entries):
        raise ValueError("teacher rows do not match entries")
    if not min_teacher_cosine < max_teacher_cosine:
        raise ValueError("min teacher cosine must be below max teacher cosine")
    teacher = normalize_rows(np.asarray(teacher, dtype=np.float32))
    rows: list[dict] = []
    for members in candidate_groups(entries).values():
        if len(members) < 2:
            continue
        member_array = np.asarray(members)
        member_teacher = teacher[member_array]
        similarity = np.empty((0, len(members)), dtype=np.float32)
        chunk_start = 0
        for local, anchor in enumerate(members):
            # Row chunks bound memory for long series groups (chunk x members floats).
            if local - chunk_start >= similarity.shape[0]:
                chunk_start = local
                similarity = member_teacher[local : local + chunk_rows] @ member_teacher.T
            row = similarity[local - chunk_start]
            order = np.argsort(-row, kind="stable")
            kept = 0
            for other_local in order:
                if kept >= per_anchor:
                    break
                if other_local == local:
                    continue
                score = float(row[other_local])
                if score < min_teacher_cosine:
                    break
                if score > max_teacher_cosine:
                    continue
                negative = members[int(other_local)]
                relation = is_negative_relation(
                    entries[anchor], entries[negative], min_gap_sec=min_gap_sec
                )
                if relation is None:
                    continue
                rows.append(
                    {
                        "anchor": entries[anchor].identifier,
                        "negative": entries[negative].identifier,
                        "teacher_cosine": round(score, 6),
                        "relation": relation,
                    }
                )
                kept += 1
    return rows


def load_hard_negatives(
    path: Path, entries: Sequence[ManifestEntry], *, allow_missing: bool = False
) -> tuple[dict[int, list[int]], int]:
    """Map dataset index -> negative dataset indexes.

    Ids outside `entries` are an error unless `allow_missing` (a `--max-images`
    subset); then they are skipped and counted.
    """
    by_id = {entry.identifier: index for index, entry in enumerate(entries)}
    mapping: dict[int, list[int]] = {}
    skipped = 0
    for row in read_jsonl(path):
        anchor = by_id.get(str(row["anchor"]))
        negative = by_id.get(str(row["negative"]))
        if anchor is None or negative is None:
            if allow_missing:
                skipped += 1
                continue
            raise ValueError(
                f"hard-negative pair references a row outside the training set: {row}"
            )
        if anchor == negative:
            raise ValueError(f"hard-negative pair is self-referential: {row}")
        mapping.setdefault(anchor, []).append(negative)
    return mapping, skipped


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--cache-dir", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--min-gap-sec", type=float, default=60.0)
    parser.add_argument("--min-teacher-cosine", type=float, default=0.55)
    parser.add_argument("--max-teacher-cosine", type=float, default=0.92)
    parser.add_argument("--per-anchor", type=int, default=2)
    args = parser.parse_args()
    if args.min_gap_sec <= 5.0:
        parser.error("min-gap-sec must exceed the 1-5 s temporal-positive window")
    if args.per_anchor < 1:
        parser.error("per-anchor must be positive")
    manifest = args.manifest.resolve()
    entries = read_manifest(manifest, training_only=True)
    cache = TeacherCache(args.cache_dir, manifest)
    teacher = np.stack([cache[entry.cache_index] for entry in entries])
    rows = mine(
        entries,
        teacher,
        min_gap_sec=args.min_gap_sec,
        min_teacher_cosine=args.min_teacher_cosine,
        max_teacher_cosine=args.max_teacher_cosine,
        per_anchor=args.per_anchor,
    )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
    )
    relations: dict[str, int] = {}
    for row in rows:
        relations[row["relation"]] = relations.get(row["relation"], 0) + 1
    anchors = len({row["anchor"] for row in rows})
    print(
        json.dumps(
            {
                "event": "complete",
                "pairs": len(rows),
                "anchors": anchors,
                "training_rows": len(entries),
                "relations": relations,
            },
            indent=2,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
