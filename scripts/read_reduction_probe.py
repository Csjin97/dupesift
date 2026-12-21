#!/usr/bin/env python3
"""Measurement-only probes for fingerprint sample read-reduction options."""

from __future__ import annotations

import argparse
import bisect
import hashlib
import json
import re
import sqlite3
import struct
import subprocess
import sys
from collections import defaultdict
from pathlib import Path
from typing import Iterable

import numpy as np


HEADER_LEN = 6
MIRROR_TAG = b"MIR4"
CROP_BYTES = 16
MIRROR_BYTES = 24


def read_varint(data: bytes, offset: int) -> tuple[int, int]:
    value = 0
    shift = 0
    while True:
        if offset >= len(data):
            raise ValueError("truncated postcard varint")
        byte = data[offset]
        offset += 1
        value |= (byte & 0x7F) << shift
        if byte < 0x80:
            return value, offset
        shift += 7
        if shift >= 70:
            raise ValueError("invalid postcard varint")


def encode_varint(value: int) -> bytes:
    if value < 0:
        raise ValueError("cannot encode a negative varint")
    out = bytearray()
    while value >= 0x80:
        out.append((value & 0x7F) | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


def hamming(a: int, b: int) -> int:
    return (a ^ b).bit_count()


def decode_tier2(blob: bytes) -> tuple[list[tuple[int, int]], bytes, list[bytes], list[bytes], int]:
    if len(blob) < HEADER_LEN or blob[:4] != b"DPSF":
        raise ValueError("not a DPSF tier-2 blob")
    if blob[4] != 2 or blob[5] != 2:
        raise ValueError(f"unexpected fingerprint header: {blob[:6]!r}")
    count, offset = read_varint(blob, HEADER_LEN)
    scenes: list[tuple[int, int]] = []
    for _ in range(count):
        timestamp_ms, offset = read_varint(blob, offset)
        phash, offset = read_varint(blob, offset)
        scenes.append((timestamp_ms, phash))
    rest = blob[offset:]
    crops: list[bytes] = []
    mirrors: list[bytes] = []
    if not rest:
        pass
    elif len(rest) == count * CROP_BYTES:
        crops = [rest[i : i + CROP_BYTES] for i in range(0, len(rest), CROP_BYTES)]
    else:
        mirror_len = len(MIRROR_TAG) + count * MIRROR_BYTES
        if len(rest) < mirror_len:
            raise ValueError("truncated mirror trailer")
        crop_len = len(rest) - mirror_len
        if crop_len not in (0, count * CROP_BYTES):
            raise ValueError("invalid crop trailer length")
        crops = (
            [rest[i : i + CROP_BYTES] for i in range(0, crop_len, CROP_BYTES)]
            if crop_len
            else []
        )
        mirror_at = crop_len
        if rest[mirror_at : mirror_at + len(MIRROR_TAG)] != MIRROR_TAG:
            raise ValueError("invalid mirror tag")
        mirrors = [
            rest[mirror_at + len(MIRROR_TAG) :],
        ]
        if len(mirrors[0]) != count * MIRROR_BYTES and count != 0:
            raise ValueError("invalid mirror trailer length")
        mirrors = [
            mirrors[0][i : i + MIRROR_BYTES]
            for i in range(0, len(mirrors[0]), MIRROR_BYTES)
        ]
    return scenes, blob[:HEADER_LEN], crops, mirrors, offset


def encode_tier2(
    scenes: list[tuple[int, int]],
    header: bytes,
    crops: list[bytes],
    mirrors: list[bytes],
) -> bytes:
    if crops and len(crops) != len(scenes):
        raise ValueError("crop count does not match scene count")
    if mirrors and len(mirrors) != len(scenes):
        raise ValueError("mirror count does not match scene count")
    payload = bytearray(encode_varint(len(scenes)))
    for timestamp_ms, phash in scenes:
        payload.extend(encode_varint(timestamp_ms))
        payload.extend(encode_varint(phash))
    payload.extend(b"".join(crops))
    if mirrors:
        payload.extend(MIRROR_TAG)
        payload.extend(b"".join(mirrors))
    return header + payload


def scene_at_samples(
    scenes: list[tuple[int, int]],
    crops: list[bytes],
    mirrors: list[bytes],
    sample_ms: Iterable[int],
) -> tuple[list[tuple[int, int]], list[bytes], list[bytes]]:
    timestamps = [scene[0] for scene in scenes]
    kept: list[tuple[int, int]] = []
    kept_crops: list[bytes] = []
    kept_mirrors: list[bytes] = []
    for timestamp_ms in sorted(set(sample_ms)):
        source_index = bisect.bisect_right(timestamps, timestamp_ms) - 1
        if source_index < 0:
            continue
        _, phash = scenes[source_index]
        if kept and hamming(kept[-1][1], phash) <= 4:
            continue
        kept.append((timestamp_ms, phash))
        if crops:
            kept_crops.append(crops[source_index])
        if mirrors:
            kept_mirrors.append(mirrors[source_index])
    return kept, kept_crops, kept_mirrors


def segment_starts(duration_ms: int, count: int, length_ms: int) -> list[int]:
    if count < 1 or length_ms < 1:
        raise ValueError("segment count and length must be positive")
    if duration_ms <= length_ms:
        return [0]
    usable = duration_ms - length_ms
    if count == 1:
        return [0]
    starts = [round(index * usable / (count - 1)) for index in range(count)]
    return sorted(set(starts))


def sample_points(
    duration_ms: int,
    *,
    grid_ms: int | None = None,
    segment_count: int | None = None,
    segment_length_ms: int | None = None,
) -> list[int]:
    if grid_ms is not None:
        return list(range(0, duration_ms + 1, grid_ms))
    if segment_count is None or segment_length_ms is None:
        raise ValueError("missing sampling configuration")
    points: set[int] = set()
    for start in segment_starts(duration_ms, segment_count, segment_length_ms):
        end = min(duration_ms, start + segment_length_ms)
        points.update(range(start, end, 1000))
    return sorted(points)


def resample_blob(
    blob: bytes,
    duration_ms: int,
    *,
    grid_ms: int | None,
    segment_count: int | None,
    segment_length_ms: int | None,
) -> bytes:
    scenes, header, crops, mirrors, _ = decode_tier2(blob)
    points = sample_points(
        duration_ms,
        grid_ms=grid_ms,
        segment_count=segment_count,
        segment_length_ms=segment_length_ms,
    )
    kept, kept_crops, kept_mirrors = scene_at_samples(scenes, crops, mirrors, points)
    return encode_tier2(kept, header, kept_crops, kept_mirrors)


def backup_database(source: Path, destination: Path) -> None:
    if destination.exists():
        raise FileExistsError(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    with sqlite3.connect(source) as source_db, sqlite3.connect(destination) as target_db:
        source_db.backup(target_db)


def mask_database(args: argparse.Namespace) -> int:
    source = Path(args.source).resolve()
    destination = Path(args.destination).resolve()
    backup_database(source, destination)
    grid_ms = args.grid_seconds * 1000 if args.grid_seconds else None
    segment_length_ms = args.segment_length_seconds * 1000 if args.segment_length_seconds else None
    durations_by_blob: dict[int, set[int]] = defaultdict(set)
    data_by_blob: dict[int, bytes] = {}
    with sqlite3.connect(destination) as db:
        rows = db.execute(
            """
            SELECT blob.id, blob.data, files.duration_ms
            FROM fingerprint_refs refs
            JOIN files ON files.id = refs.file_id
            JOIN fingerprint_blobs blob
              ON blob.id = refs.tier2_id OR blob.id = refs.partial_id
            WHERE files.duration_ms IS NOT NULL
              AND (refs.tier2_id IS NOT NULL OR refs.partial_id IS NOT NULL)
            ORDER BY blob.id
            """
        ).fetchall()
        for blob_id, blob, duration_ms in rows:
            data_by_blob[blob_id] = bytes(blob)
            durations_by_blob[blob_id].add(int(duration_ms))

        changed_blobs = 0
        scenes_before = 0
        scenes_after = 0
        for blob_id in sorted(data_by_blob):
            outputs: set[bytes] = set()
            original = data_by_blob[blob_id]
            old_scenes, _, _, _, _ = decode_tier2(original)
            scenes_before += len(old_scenes)
            for duration_ms in durations_by_blob[blob_id]:
                outputs.add(
                    resample_blob(
                        original,
                        duration_ms,
                        grid_ms=grid_ms,
                        segment_count=args.segment_count,
                        segment_length_ms=segment_length_ms,
                    )
                )
            if len(outputs) != 1:
                raise RuntimeError(
                    f"blob {blob_id} is shared by files with conflicting durations"
                )
            replacement = outputs.pop()
            new_scenes, _, _, _, _ = decode_tier2(replacement)
            scenes_after += len(new_scenes)
            db.execute("UPDATE fingerprint_blobs SET data=? WHERE id=?", (replacement, blob_id))
            changed_blobs += int(replacement != original)
        db.commit()
    report = {
        "source": str(source),
        "destination": str(destination),
        "grid_seconds": args.grid_seconds,
        "segment_count": args.segment_count,
        "segment_length_seconds": args.segment_length_seconds,
        "blobs": len(data_by_blob),
        "changed_blobs": changed_blobs,
        "scenes_before": scenes_before,
        "scenes_after": scenes_after,
        "scene_share": scenes_after / scenes_before if scenes_before else 0.0,
    }
    if args.out:
        Path(args.out).write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0


def evenly_spaced(values: list[str], count: int) -> list[str]:
    if len(values) <= count:
        return values
    return [values[round(index * (len(values) - 1) / (count - 1))] for index in range(count)]


def probe_packets(ffprobe: Path, path: Path) -> tuple[list[dict], float]:
    command = [
        str(ffprobe),
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_packets",
        "-show_entries",
        "packet=pts_time,duration_time,size,flags:format=duration",
        "-of",
        "json",
        str(path),
    ]
    data = json.loads(subprocess.run(command, check=True, capture_output=True).stdout)
    packets = []
    for packet in data.get("packets", []):
        if "pts_time" not in packet or "size" not in packet:
            continue
        packets.append(
            {
                "pts": float(packet["pts_time"]),
                "size": int(packet["size"]),
                "flags": packet.get("flags", ""),
            }
        )
    packets.sort(key=lambda packet: packet["pts"])
    duration_s = float(data["format"]["duration"])
    return packets, duration_s


def segment_packet_bytes(
    packets: list[dict], duration_ms: int, segment_count: int, segment_length_ms: int
) -> int:
    pts = [packet["pts"] for packet in packets]
    keyframes = [index for index, packet in enumerate(packets) if "K" in packet["flags"]]
    keyframe_pts = [pts[index] for index in keyframes]
    selected: set[int] = set()
    for start_ms in segment_starts(duration_ms, segment_count, segment_length_ms):
        start_s = start_ms / 1000.0
        end_s = (start_ms + segment_length_ms) / 1000.0
        key_index = bisect.bisect_right(keyframe_pts, start_s) - 1
        begin = keyframes[key_index] if key_index >= 0 else 0
        stop = bisect.bisect_right(pts, end_s)
        selected.update(range(begin, stop))
    return sum(packets[index]["size"] for index in selected)


def packet_estimate(args: argparse.Namespace) -> int:
    corpus = Path(args.corpus)
    ffprobe = Path(args.ffprobe)
    if args.all_videos:
        video_suffixes = {".mkv", ".mov", ".mp4", ".mpg", ".mpeg"}
        rows = [
            path.name
            for path in corpus.iterdir()
            if path.is_file() and path.suffix.lower() in video_suffixes
        ]
    else:
        rows = [
            row.split("\t")[0]
            for row in (corpus / "manifest.tsv").read_text(encoding="utf-8").splitlines()
            if row.strip()
        ]
    selected = evenly_spaced(sorted(rows), args.files)
    configurations = [
        (10, 10),
        (20, 5),
    ]
    rows_out = []
    aggregate = {str(config): {"read": 0, "file": 0} for config in configurations}
    for name in selected:
        path = corpus / name
        packets, duration_s = probe_packets(ffprobe, path)
        duration_ms = round(duration_s * 1000)
        file_bytes = path.stat().st_size
        result: dict[str, object] = {
            "file": name,
            "duration_s": duration_s,
            "file_bytes": file_bytes,
        }
        for count, length in configurations:
            read = segment_packet_bytes(packets, duration_ms, count, length * 1000)
            key = str((count, length))
            result[key] = {"bytes": read, "share": read / file_bytes}
            aggregate[key]["read"] += read
            aggregate[key]["file"] += file_bytes
        rows_out.append(result)
    report = {
        "files": rows_out,
        "aggregate": {
            key: value["read"] / value["file"] if value["file"] else 0.0
            for key, value in aggregate.items()
        },
    }
    if args.out:
        Path(args.out).write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0


def dct_basis(repo: Path) -> np.ndarray:
    text = (repo / "crates/dupesift-fingerprint/src/dct_basis.rs").read_text(encoding="utf-8")
    bit_patterns = [int(value.replace("_", ""), 16) for value in re.findall(r"0x([0-9a-fA-F_]+)", text)]
    if len(bit_patterns) != 1024:
        raise ValueError(f"expected 1024 DCT values, found {len(bit_patterns)}")
    values = [struct.unpack("<d", value.to_bytes(8, "little"))[0] for value in bit_patterns]
    return np.asarray(values, dtype=np.float64).reshape(32, 32)


def keyframe_hashes(ffmpeg: Path, path: Path, basis: np.ndarray) -> list[int]:
    command = [
        str(ffmpeg),
        "-v",
        "error",
        "-nostdin",
        "-skip_frame",
        "nokey",
        "-skip_loop_filter",
        "all",
        "-threads:v",
        "2",
        "-i",
        str(path),
        "-map",
        "0:v:0",
        "-an",
        "-vf",
        "scale=32:32:flags=area,format=gray",
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "pipe:1",
    ]
    raw = subprocess.run(command, check=True, capture_output=True).stdout
    if len(raw) % 1024:
        raise ValueError(f"partial frame output from {path}")
    hashes = []
    for offset in range(0, len(raw), 1024):
        grid = np.frombuffer(raw, dtype=np.uint8, count=1024, offset=offset).reshape(32, 32)
        low = basis.T @ grid.astype(np.float64) @ basis
        low = low[:8, :8].ravel()
        ac_energy = float(np.dot(low[1:], low[1:]))
        if ac_energy < 30000.0:
            hashes.append(0)
            continue
        ordered = np.sort(low)
        median = (float(ordered[31]) + float(ordered[32])) / 2.0
        hashes.append(
            sum(1 << (63 - index) for index, coefficient in enumerate(low) if coefficient > median)
        )
    return hashes


def distinct_match_count(left: list[int], right: list[int], max_distance: int) -> int:
    adjacency = [
        [index for index, b_hash in enumerate(right) if hamming(a_hash, b_hash) <= max_distance]
        for a_hash in left
    ]
    matched_right: dict[int, int] = {}

    def assign(left_index: int, visited: set[int]) -> bool:
        for right_index in adjacency[left_index]:
            if right_index in visited:
                continue
            visited.add(right_index)
            previous = matched_right.get(right_index)
            if previous is None or assign(previous, visited):
                matched_right[right_index] = left_index
                return True
        return False

    total = 0
    for left_index in range(len(left)):
        if assign(left_index, set()):
            total += 1
    return total


def keyframe_probe(args: argparse.Namespace) -> int:
    gt = json.loads(Path(args.ground_truth).read_text(encoding="utf-8"))
    stems = {
        pair[key]
        for group in ("positive_pairs", "negative_pairs")
        for pair in gt[group]
        for key in ("query_id", "reference_id")
    }
    videos = Path(args.videos)
    basis = dct_basis(Path(args.repo))
    hashes: dict[str, list[int]] = {}
    for index, stem in enumerate(sorted(stems), start=1):
        path = videos / f"{stem}.mp4"
        hashes[stem] = keyframe_hashes(Path(args.ffmpeg), path, basis)
        print(f"[{index}/{len(stems)}] {stem}: {len(hashes[stem])} keyframes", file=sys.stderr)

    report: dict[str, object] = {"files": len(stems), "max_distance": args.max_distance}
    for group in ("positive_pairs", "negative_pairs"):
        pair_reports = []
        for pair in gt[group]:
            left = pair["query_id"]
            right = pair["reference_id"]
            if left == right:
                continue
            matches = distinct_match_count(hashes[left], hashes[right], args.max_distance)
            pair_reports.append(
                {
                    "query_id": left,
                    "reference_id": right,
                    "matches": matches,
                }
            )
        qualifying = sum(item["matches"] >= args.min_matches for item in pair_reports)
        report[group] = {
            "pairs": len(pair_reports),
            "qualifying": qualifying,
            "qualifying_share": qualifying / len(pair_reports) if pair_reports else 0.0,
            "at_least_one": sum(item["matches"] >= 1 for item in pair_reports),
            "details": pair_reports,
        }
    if args.out:
        Path(args.out).write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0


def verify_roundtrip(args: argparse.Namespace) -> int:
    with sqlite3.connect(Path(args.database)) as db:
        blobs = db.execute(
            """
            SELECT DISTINCT blob.data
            FROM fingerprint_refs refs
            JOIN fingerprint_blobs blob
              ON blob.id = refs.tier2_id OR blob.id = refs.partial_id
            LIMIT ?
            """,
            (args.limit,),
        ).fetchall()
    for (blob,) in blobs:
        scenes, header, crops, mirrors, _ = decode_tier2(bytes(blob))
        encoded = encode_tier2(scenes, header, crops, mirrors)
        if encoded != bytes(blob):
            digest = hashlib.blake2b(encoded).hexdigest()[:16]
            raise AssertionError(f"postcard round-trip differs ({digest})")
    print(json.dumps({"blobs": len(blobs), "round_trip": True}))
    return 0


def parser() -> argparse.ArgumentParser:
    root = argparse.ArgumentParser()
    sub = root.add_subparsers(dest="command", required=True)

    mask = sub.add_parser("mask-db")
    mask.add_argument("source")
    mask.add_argument("destination")
    mask.add_argument("--grid-seconds", type=int)
    mask.add_argument("--segment-count", type=int)
    mask.add_argument("--segment-length-seconds", type=int)
    mask.add_argument("--out")
    mask.set_defaults(func=mask_database)

    packets = sub.add_parser("packet-estimate")
    packets.add_argument("--corpus", required=True)
    packets.add_argument("--ffprobe", required=True)
    packets.add_argument("--files", type=int, default=10)
    packets.add_argument("--all-videos", action="store_true")
    packets.add_argument("--out")
    packets.set_defaults(func=packet_estimate)

    keyframes = sub.add_parser("keyframe")
    keyframes.add_argument("--ffmpeg", required=True)
    keyframes.add_argument("--repo", required=True)
    keyframes.add_argument("--videos", required=True)
    keyframes.add_argument("--ground-truth", required=True)
    keyframes.add_argument("--max-distance", type=int, default=6)
    keyframes.add_argument("--min-matches", type=int, default=2)
    keyframes.add_argument("--out")
    keyframes.set_defaults(func=keyframe_probe)

    verify = sub.add_parser("verify-roundtrip")
    verify.add_argument("database")
    verify.add_argument("--limit", type=int, default=10)
    verify.set_defaults(func=verify_roundtrip)
    return root


def main() -> int:
    args = parser().parse_args()
    try:
        return args.func(args)
    except (OSError, sqlite3.Error, subprocess.CalledProcessError, ValueError) as error:
        print(f"probe failed: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
