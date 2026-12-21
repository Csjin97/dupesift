#!/usr/bin/env python3
"""Dump deterministic parity checksums from a dupesift eval DB (copying DB first).

Reusable across P0 (baseline), P2 (indexer learned branch), and P5 (adoption)
to verify byte-identical learned_embeddings and learned_relations independent of
files.id insertion order and timestamps.

Usage:
  python scripts/dump_pipeline_parity.py --db data/eval/<run>/dupesift.db --out parity.json
  python scripts/dump_pipeline_parity.py --run data/eval/<run> --summary
  python scripts/dump_pipeline_parity.py --run data/eval/<new> --compare baseline_parity.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import posixpath
import shutil
import sqlite3
import struct
import sys
import tempfile
from pathlib import Path
from typing import Any


def _sha256_bytes(data: bytes | None) -> str | None:
    if data is None:
        return None
    return hashlib.sha256(data).hexdigest()


def _copy_db_with_sidecars(db_path: Path, dst_dir: Path) -> Path:
    dst_db = dst_dir / db_path.name
    for suffix in ("", "-wal", "-shm"):
        src = Path(str(db_path) + suffix)
        if src.exists():
            shutil.copy2(src, Path(str(dst_db) + suffix))
    return dst_db


def _normalize_rel_paths(id_to_path: dict[int, str]) -> dict[int, str]:
    if not id_to_path:
        return {}
    norm = {fid: p.replace("\\", "/") for fid, p in id_to_path.items()}
    # Strip longest common directory prefix so paths are portable across machines/worktrees.
    dirs = [posixpath.dirname(p) for p in norm.values()]
    common = posixpath.commonpath(dirs) if dirs else ""
    out: dict[int, str] = {}
    for fid, p in norm.items():
        if common and p.startswith(common + "/"):
            rel = p[len(common) + 1 :]
        else:
            rel = posixpath.basename(p)
        out[fid] = rel
    return out


def dump_parity(db_path: Path) -> dict[str, Any]:
    if not db_path.is_file():
        raise FileNotFoundError(f"Database not found: {db_path}")

    with tempfile.TemporaryDirectory(prefix="dupesift-parity-") as tmp:
        copy_db = _copy_db_with_sidecars(db_path, Path(tmp))
        conn = sqlite3.connect(str(copy_db))
        try:
            id_to_raw = {
                row[0]: row[1]
                for row in conn.execute(
                    "SELECT id, path FROM files WHERE deleted_at IS NULL"
                )
            }
            id_to_rel = _normalize_rel_paths(id_to_raw)

            # 1. learned_embeddings per file
            emb_rows: list[dict[str, Any]] = []
            for row in conn.execute(
                """
                SELECT file_id, model_id, status, sample_count, dims, scale,
                       reused, blob, phashes
                FROM learned_embeddings
                """
            ):
                (
                    file_id,
                    model_id,
                    status,
                    sample_count,
                    dims,
                    scale,
                    reused,
                    blob,
                    phashes,
                ) = row
                if file_id not in id_to_rel:
                    continue
                scale_f64_hex = struct.pack("<d", float(scale)).hex()
                emb_rows.append(
                    {
                        "rel_path": id_to_rel[file_id],
                        "model_id": model_id,
                        "status": status,
                        "sample_count": int(sample_count),
                        "dims": int(dims),
                        "scale": float(scale),
                        "scale_f64_hex": scale_f64_hex,
                        "reused": int(reused),
                        "blob_sha256": _sha256_bytes(blob),
                        "phashes_sha256": _sha256_bytes(phashes),
                    }
                )
            emb_rows.sort(key=lambda r: (r["rel_path"].lower(), r["rel_path"], r["model_id"]))

            emb_hasher = hashlib.sha256()
            for r in emb_rows:
                line = json.dumps(
                    [
                        r["rel_path"],
                        r["model_id"],
                        r["status"],
                        r["sample_count"],
                        r["dims"],
                        r["scale_f64_hex"],
                        r["blob_sha256"],
                        r["phashes_sha256"],
                    ],
                    separators=(",", ":"),
                    ensure_ascii=False,
                )
                emb_hasher.update(line.encode("utf-8") + b"\n")
            embeddings_sha256 = emb_hasher.hexdigest()

            # 2. learned_relations (order-independent pair key, excluding created_at)
            rel_rows: list[dict[str, Any]] = []
            grade_counts: dict[str, int] = {"CONFIRMED": 0, "NEEDS_REVIEW": 0, "NULL": 0}
            matched_count = 0
            veto_hit_count = 0
            phash_found_count = 0
            versions: set[str] = set()

            for row in conn.execute(
                """
                SELECT file_a, file_b, version, matched, veto_hit, phash_found,
                       grade, clip_file, score_x1000, explained_x1000,
                       clip_start_ms, clip_end_ms, source_start_ms, source_end_ms,
                       matched_scenes, clip_scenes
                FROM learned_relations
                """
            ):
                (
                    file_a,
                    file_b,
                    version,
                    matched,
                    veto_hit,
                    phash_found,
                    grade,
                    clip_file,
                    score_x1000,
                    explained_x1000,
                    clip_start_ms,
                    clip_end_ms,
                    source_start_ms,
                    source_end_ms,
                    matched_scenes,
                    clip_scenes,
                ) = row
                if file_a not in id_to_rel or file_b not in id_to_rel:
                    continue
                pa, pb = id_to_rel[file_a], id_to_rel[file_b]
                if (pa.lower(), pa) > (pb.lower(), pb):
                    pa, pb = pb, pa
                clip_rel = id_to_rel.get(clip_file) if clip_file is not None else None
                versions.add(version)
                if matched:
                    matched_count += 1
                if veto_hit:
                    veto_hit_count += 1
                if phash_found:
                    phash_found_count += 1
                grade_counts[grade if grade is not None else "NULL"] = (
                    grade_counts.get(grade if grade is not None else "NULL", 0) + 1
                )
                rel_rows.append(
                    {
                        "pair": [pa, pb],
                        "version": version,
                        "matched": int(matched),
                        "veto_hit": int(veto_hit),
                        "phash_found": int(phash_found),
                        "grade": grade,
                        "clip_file": clip_rel,
                        "score_x1000": int(score_x1000),
                        "explained_x1000": int(explained_x1000),
                        "clip_start_ms": clip_start_ms,
                        "clip_end_ms": clip_end_ms,
                        "source_start_ms": source_start_ms,
                        "source_end_ms": source_end_ms,
                        "matched_scenes": matched_scenes,
                        "clip_scenes": clip_scenes,
                    }
                )
            rel_rows.sort(
                key=lambda r: (
                    r["pair"][0].lower(),
                    r["pair"][0],
                    r["pair"][1].lower(),
                    r["pair"][1],
                )
            )

            rel_hasher = hashlib.sha256()
            for r in rel_rows:
                line = json.dumps(r, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
                rel_hasher.update(line.encode("utf-8") + b"\n")
            relations_sha256 = rel_hasher.hexdigest()

            # 3. duplicate_groups summary
            group_counts = {
                f"{origin}:{trust}": int(cnt)
                for origin, trust, cnt in conn.execute(
                    """
                    SELECT origin, trust_level, COUNT(*)
                    FROM duplicate_groups
                    GROUP BY origin, trust_level
                    ORDER BY origin, trust_level
                    """
                )
            }

            models = sorted({r["model_id"] for r in emb_rows})
            total_frames = sum(r["sample_count"] for r in emb_rows)
            total_reused = sum(r["reused"] for r in emb_rows)

            return {
                "schema": 1,
                "active_files": len(id_to_rel),
                "models": models,
                "embeddings": {
                    "count": len(emb_rows),
                    "total_frames": total_frames,
                    "total_reused": total_reused,
                    "sha256": embeddings_sha256,
                    "files": emb_rows,
                },
                "learned_relations": {
                    "count": len(rel_rows),
                    "versions": sorted(versions),
                    "matched": matched_count,
                    "veto_hit": veto_hit_count,
                    "phash_found": phash_found_count,
                    "grades": grade_counts,
                    "sha256": relations_sha256,
                },
                "duplicate_groups": group_counts,
            }
        finally:
            conn.close()


def compare_parity(baseline: dict[str, Any], candidate: dict[str, Any]) -> list[str]:
    diffs: list[str] = []
    if baseline["embeddings"]["sha256"] != candidate["embeddings"]["sha256"]:
        diffs.append(
            f"embeddings.sha256 mismatch: base={baseline['embeddings']['sha256']} cand={candidate['embeddings']['sha256']}"
        )
        base_map = {(r["rel_path"], r["model_id"]): r for r in baseline["embeddings"]["files"]}
        cand_map = {(r["rel_path"], r["model_id"]): r for r in candidate["embeddings"]["files"]}
        for k in sorted(set(base_map) - set(cand_map)):
            diffs.append(f"  missing embedding: {k}")
        for k in sorted(set(cand_map) - set(base_map)):
            diffs.append(f"  extra embedding: {k}")
        for k in sorted(set(base_map) & set(cand_map)):
            b, c = base_map[k], cand_map[k]
            fields = [
                f
                for f in ("status", "sample_count", "dims", "scale_f64_hex", "blob_sha256", "phashes_sha256")
                if b[f] != c[f]
            ]
            if fields:
                diffs.append(f"  changed embedding {k}: fields={fields}")

    if baseline["learned_relations"]["sha256"] != candidate["learned_relations"]["sha256"]:
        diffs.append(
            f"learned_relations.sha256 mismatch: base={baseline['learned_relations']['sha256']} cand={candidate['learned_relations']['sha256']}"
        )
        diffs.append(
            f"  base grades={baseline['learned_relations']['grades']} cand grades={candidate['learned_relations']['grades']}"
        )
    return diffs


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--db", type=Path, help="Path to dupesift.db")
    group.add_argument("--run", type=Path, help="Eval run directory containing dupesift.db")
    parser.add_argument("--out", type=Path, help="Write full parity JSON to this path")
    parser.add_argument("--summary", action="store_true", help="Print compact summary instead of full per-file JSON")
    parser.add_argument("--compare", type=Path, help="Compare against a baseline parity JSON file")
    args = parser.parse_args()

    db_path = args.db if args.db else (args.run / "dupesift.db")
    result = dump_parity(db_path)

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    if args.compare:
        baseline = json.loads(args.compare.read_text(encoding="utf-8"))
        diffs = compare_parity(baseline, result)
        if diffs:
            print("PARITY MISMATCH:", file=sys.stderr)
            for d in diffs[:50]:
                print(d, file=sys.stderr)
            if len(diffs) > 50:
                print(f"  ... and {len(diffs) - 50} more", file=sys.stderr)
            return 1
        print(
            f"PARITY OK: embeddings={result['embeddings']['sha256'][:16]} "
            f"relations={result['learned_relations']['sha256'][:16]}"
        )
        return 0

    if args.summary or args.out:
        summary = {
            "active_files": result["active_files"],
            "models": result["models"],
            "embeddings": {k: v for k, v in result["embeddings"].items() if k != "files"},
            "learned_relations": result["learned_relations"],
            "duplicate_groups": result["duplicate_groups"],
        }
        print(json.dumps(summary, indent=2, ensure_ascii=False))
    else:
        print(json.dumps(result, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
