#!/usr/bin/env python3
"""Offline split-noref probe: extract 1 fps 320x320 RGB frames with -skip_frame noref
-skip_loop_filter all, embed with SSCD ONNX, write into a COPY of a P0 precise DB,
compute all-frame cosine distribution vs P0, and optionally verify baseline parity.

No product code changes. All temp/output stays on D:.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import re
import shutil
import sqlite3
import struct
import subprocess
import time
from pathlib import Path
from typing import Any

import numpy as np
import onnxruntime as ort

DEFAULT_INPUT_SIZE = 256
EMBEDDING_DIMS = 512
BATCH_SIZE = 16
INT8_SCALE = np.float32(1.0 / 127.0)
IMAGENET_MEAN = np.array([0.485, 0.456, 0.406], dtype=np.float32)
IMAGENET_STD = np.array([0.229, 0.224, 0.225], dtype=np.float32)
RESET_COLOR_TAGS = "setparams=color_primaries=unknown:color_trc=unknown"


def set_below_normal_priority() -> None:
    if os.name == "nt":
        k32 = ctypes.windll.kernel32
        handle = k32.GetCurrentProcess()
        k32.SetPriorityClass(handle, 0x00004000)  # BELOW_NORMAL_PRIORITY_CLASS


def load_dct_basis(repo: Path) -> np.ndarray:
    source = (repo / "crates/dupesift-fingerprint/src/dct_basis.rs").read_text(encoding="utf-8")
    bits = [int(tok.replace("_", ""), 16) for tok in re.findall(r"0x[0-9a-fA-F_]+", source)]
    if len(bits) != 1024:
        raise RuntimeError(f"Expected 1024 DCT basis bits, got {len(bits)}")
    vals = [struct.unpack(">d", b.to_bytes(8, "big"))[0] for b in bits]
    return np.asarray(vals, dtype=np.float64).reshape(32, 32)


def frame_phash(rgb: np.ndarray, input_size: int, basis_t: np.ndarray, basis: np.ndarray) -> int:
    # rgb shape: (input_size, input_size, 3) uint8; input_size must be a multiple of 32.
    tile = input_size // 32
    r = rgb[:, :, 0].astype(np.uint32)
    g = rgb[:, :, 1].astype(np.uint32)
    b = rgb[:, :, 2].astype(np.uint32)
    luma = ((77 * r + 150 * g + 29 * b) >> 8).astype(np.uint32)
    grid = luma.reshape(32, tile, 32, tile).sum(axis=(1, 3), dtype=np.uint32) / float(tile * tile)
    low = basis_t @ grid @ basis
    energy = float(np.square(low.flat[1:]).sum())
    if energy < 30_000.0:
        return 0
    ordered = np.sort(low, axis=None)
    median = (float(ordered[31]) + float(ordered[32])) / 2.0
    value = 0
    for idx, coeff in enumerate(low.flat):
        if coeff > median:
            value |= 1 << (63 - idx)
    return value


def rgb_to_nchw(rgb: np.ndarray) -> np.ndarray:
    # Exact match to crates/dupesift-daemon/src/precise/preprocess.rs:
    # x * (1 / (255 * std)) + (-mean / std)
    scale = (np.float32(1.0) / (np.float32(255.0) * IMAGENET_STD)).reshape(1, 1, 3)
    offset = (-IMAGENET_MEAN / IMAGENET_STD).reshape(1, 1, 3)
    norm = rgb.astype(np.float32) * scale + offset
    return np.transpose(norm, (2, 0, 1))  # (3, H, W)


def l2_normalize_and_quantize(out: np.ndarray) -> bytes:
    # out shape: (N, 512) float32
    norms = np.linalg.norm(out, axis=1, keepdims=True)
    safe = np.where(norms > np.finfo(np.float32).eps, norms, np.float32(1.0))
    unit = np.where(norms > np.finfo(np.float32).eps, out / safe, out)
    scaled = unit / INT8_SCALE
    # Rust f32::round() is round-half-away-from-zero
    rounded = np.copysign(np.floor(np.abs(scaled) + np.float32(0.5)), scaled)
    clamped = np.clip(rounded, -127.0, 127.0).astype(np.int8)
    return clamped.tobytes()


def ffmpeg_rgb_args(ffmpeg: Path, video_path: str, input_size: int, noref: bool) -> list[str]:
    args = [str(ffmpeg), "-v", "error", "-hide_banner", "-nostdin"]
    if noref:
        args += ["-skip_frame", "noref", "-skip_loop_filter", "all"]
    args += [
        "-threads:v", "2",
        "-i", video_path,
        "-map", "0:v:0", "-an", "-sn", "-dn",
        "-vf", f"fps=1,{RESET_COLOR_TAGS},scale={input_size}:{input_size}",
        "-filter_threads", "1", "-threads:v", "1",
        "-f", "rawvideo", "-pix_fmt", "rgb24", "-",
    ]
    return args


def extract_file(
    ffmpeg: Path,
    video_path: str,
    input_size: int,
    noref: bool,
    sess: ort.InferenceSession,
    input_name: str,
    output_name: str,
    basis: np.ndarray,
    basis_t: np.ndarray,
) -> dict[str, Any]:
    t0 = time.perf_counter()
    decode_s = 0.0
    preprocess_s = 0.0
    inference_s = 0.0
    rgb_frame_bytes = input_size * input_size * 3

    cmd = ffmpeg_rgb_args(ffmpeg, video_path, input_size, noref)
    creationflags = 0x00004000 if os.name == "nt" else 0  # BELOW_NORMAL_PRIORITY_CLASS
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        creationflags=creationflags,
    )
    assert proc.stdout is not None and proc.stderr is not None

    resolved = bytearray()
    phashes: list[int] = []
    slots: list[bool] = []  # True = infer, False = copy
    batch: list[np.ndarray] = []
    prev_phash: int | None = None
    samples = 0
    reused = 0

    def flush() -> None:
        nonlocal inference_s
        if batch:
            t_inf0 = time.perf_counter()
            inp = np.stack(batch, axis=0)  # (B, 3, H, W)
            out = sess.run([output_name], {input_name: inp})[0]
            inference_s += time.perf_counter() - t_inf0
            q_bytes = l2_normalize_and_quantize(out)
            row_idx = 0
            for is_infer in slots:
                if is_infer:
                    resolved.extend(q_bytes[row_idx * EMBEDDING_DIMS : (row_idx + 1) * EMBEDDING_DIMS])
                    row_idx += 1
                else:
                    resolved.extend(resolved[-EMBEDDING_DIMS:])
            batch.clear()
            slots.clear()
        elif slots:
            for _ in slots:
                resolved.extend(resolved[-EMBEDDING_DIMS:])
            slots.clear()

    try:
        while True:
            t_dec0 = time.perf_counter()
            raw = proc.stdout.read(rgb_frame_bytes)
            decode_s += time.perf_counter() - t_dec0
            if len(raw) < rgb_frame_bytes:
                break
            t_pre0 = time.perf_counter()
            rgb = np.frombuffer(raw, dtype=np.uint8).reshape(input_size, input_size, 3)
            ph = frame_phash(rgb, input_size, basis_t, basis)
            is_reuse = (prev_phash is not None) and (prev_phash == ph)
            prev_phash = ph
            phashes.append(ph)
            samples += 1
            if is_reuse:
                reused += 1
                slots.append(False)
                preprocess_s += time.perf_counter() - t_pre0
            else:
                batch.append(rgb_to_nchw(rgb))
                slots.append(True)
                preprocess_s += time.perf_counter() - t_pre0
                if len(batch) >= BATCH_SIZE:
                    flush()
        flush()
        stderr_data = proc.stderr.read().decode("utf-8", errors="replace")
        rc = proc.wait()
        if rc != 0:
            raise RuntimeError(f"FFmpeg failed ({rc}) for {video_path}: {stderr_data[-400:]}")
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()

    total_s = time.perf_counter() - t0
    phashes_blob = np.asarray(phashes, dtype="<u8").tobytes()
    return {
        "samples": samples,
        "reused": reused,
        "blob": bytes(resolved),
        "phashes": phashes_blob,
        "total_ms": total_s * 1000.0,
        "decode_ms": decode_s * 1000.0,
        "preprocess_ms": preprocess_s * 1000.0,
        "inference_ms": inference_s * 1000.0,
    }


def dequantize_matrix(blob: bytes, dims: int, scale: float) -> np.ndarray:
    arr = np.frombuffer(blob, dtype=np.int8).reshape(-1, dims).astype(np.float32) * np.float32(scale)
    norms = np.linalg.norm(arr, axis=1, keepdims=True)
    safe = np.where(norms > 1e-8, norms, 1.0)
    return arr / safe


def copy_db_with_sidecars(src_db: Path, dst_db: Path) -> None:
    dst_db.parent.mkdir(parents=True, exist_ok=True)
    for suffix in ("", "-wal", "-shm"):
        src = Path(str(src_db) + suffix)
        dst = Path(str(dst_db) + suffix)
        if dst.exists():
            dst.unlink()
        if src.exists():
            shutil.copy2(src, dst)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--src-db", type=Path, required=True, help="Baseline precise dupesift.db")
    parser.add_argument("--out-dir", type=Path, required=True, help="Output dir for copied DB + stats")
    parser.add_argument("--onnx", type=Path, required=True, help="Path to precise-scan ONNX model")
    parser.add_argument("--input-size", type=int, default=0, help="Square input size (0 = auto-detect from ONNX)")
    parser.add_argument("--ffmpeg", type=Path, required=True, help="Path to ffmpeg.exe")
    parser.add_argument("--intra-threads", type=int, default=1)
    parser.add_argument("--no-noref", action="store_true", help="Disable -skip_frame noref (parity check mode)")
    parser.add_argument("--limit", type=int, default=0, help="Limit number of files (for quick smoke)")
    args = parser.parse_args()

    set_below_normal_priority()
    repo = Path(__file__).resolve().parents[2]
    basis_full = load_dct_basis(repo)
    basis = basis_full[:, :8]
    basis_t = basis.T

    opts = ort.SessionOptions()
    opts.intra_op_num_threads = args.intra_threads
    opts.inter_op_num_threads = 1
    sess = ort.InferenceSession(str(args.onnx), sess_options=opts, providers=["CPUExecutionProvider"])
    input_meta = sess.get_inputs()[0]
    input_name = input_meta.name
    output_name = sess.get_outputs()[0].name
    if args.input_size > 0:
        input_size = args.input_size
    elif len(input_meta.shape) == 4 and isinstance(input_meta.shape[2], int) and input_meta.shape[2] == input_meta.shape[3]:
        input_size = int(input_meta.shape[2])
    else:
        input_size = DEFAULT_INPUT_SIZE
    if input_size <= 0 or input_size % 32 != 0:
        raise RuntimeError(f"Expected input_size to be a positive multiple of 32, got {input_size}")

    args.out_dir.mkdir(parents=True, exist_ok=True)
    dst_db = args.out_dir / "dupesift.db"
    copy_db_with_sidecars(args.src_db, dst_db)

    conn = sqlite3.connect(str(dst_db))
    rows = conn.execute(
        """
        SELECT f.id, f.path, f.content_hash, e.model_id, e.sample_count, e.dims,
               e.scale, e.blob, e.phashes, e.reused, e.created_at
        FROM files f
        JOIN learned_embeddings e ON e.file_id = f.id
        WHERE f.deleted_at IS NULL AND e.status = 'DONE'
        ORDER BY f.id
        """
    ).fetchall()
    if args.limit > 0:
        rows = rows[: args.limit]

    noref = not args.no_noref
    t_wall0 = time.perf_counter()
    cache_by_hash: dict[bytes, dict[str, Any]] = {}
    all_cosines: list[np.ndarray] = []
    file_stats: list[dict[str, Any]] = []
    totals = {
        "files_total": len(rows),
        "files_extracted": 0,
        "files_copied_exact": 0,
        "p0_frames": 0,
        "new_frames": 0,
        "p0_reused": 0,
        "new_reused": 0,
        "frame_count_mismatches": 0,
        "total_ms": 0.0,
        "decode_ms": 0.0,
        "preprocess_ms": 0.0,
        "inference_ms": 0.0,
    }

    for idx, row in enumerate(rows, 1):
        fid, fpath, content_hash, model_id, p0_samples, p0_dims, p0_scale, p0_blob, p0_phashes, p0_reused, created_at = row
        if content_hash is not None and content_hash in cache_by_hash:
            ext = cache_by_hash[content_hash]
            copied_exact = True
            totals["files_copied_exact"] += 1
        else:
            ext = extract_file(args.ffmpeg, fpath, input_size, noref, sess, input_name, output_name, basis, basis_t)
            copied_exact = False
            totals["files_extracted"] += 1
            for k in ("total_ms", "decode_ms", "preprocess_ms", "inference_ms"):
                totals[k] += ext[k]
            if content_hash is not None:
                cache_by_hash[content_hash] = ext

        totals["p0_frames"] += p0_samples
        totals["new_frames"] += ext["samples"]
        totals["p0_reused"] += p0_reused
        totals["new_reused"] += ext["reused"]
        if p0_samples != ext["samples"]:
            totals["frame_count_mismatches"] += 1

        p0_mat = dequantize_matrix(p0_blob, p0_dims, p0_scale)
        new_mat = dequantize_matrix(ext["blob"], EMBEDDING_DIMS, float(INT8_SCALE))
        n_cmp = min(len(p0_mat), len(new_mat))
        if n_cmp > 0:
            cos = np.sum(p0_mat[:n_cmp] * new_mat[:n_cmp], axis=1)
            all_cosines.append(cos)
            cos_min = float(cos.min())
            cos_p5 = float(np.percentile(cos, 5))
            cos_med = float(np.median(cos))
            cos_mean = float(cos.mean())
        else:
            cos_min = cos_p5 = cos_med = cos_mean = float("nan")

        blob_exact = (p0_blob == ext["blob"])
        phashes_exact = (p0_phashes == ext["phashes"])

        file_stats.append(
            {
                "file_id": fid,
                "name": Path(fpath).name,
                "copied_exact": copied_exact,
                "p0_samples": p0_samples,
                "new_samples": ext["samples"],
                "p0_reused": p0_reused,
                "new_reused": ext["reused"],
                "blob_exact": blob_exact,
                "phashes_exact": phashes_exact,
                "compared_frames": n_cmp,
                "cos_min": cos_min,
                "cos_p5": cos_p5,
                "cos_median": cos_med,
                "cos_mean": cos_mean,
                "total_ms": 0.0 if copied_exact else round(ext["total_ms"], 1),
                "decode_ms": 0.0 if copied_exact else round(ext["decode_ms"], 1),
                "preprocess_ms": 0.0 if copied_exact else round(ext["preprocess_ms"], 1),
                "inference_ms": 0.0 if copied_exact else round(ext["inference_ms"], 1),
            }
        )

        # Write replaced embeddings into the copied DB
        conn.execute(
            """
            UPDATE learned_embeddings
            SET sample_count = ?, dims = ?, scale = ?, blob = ?, reused = ?, phashes = ?, created_at = ?
            WHERE file_id = ? AND model_id = ?
            """,
            (
                ext["samples"],
                EMBEDDING_DIMS,
                float(INT8_SCALE),
                ext["blob"],
                ext["reused"],
                ext["phashes"],
                created_at + 100,
                fid,
                model_id,
            ),
        )
        if idx % 10 == 0 or idx == len(rows):
            print(
                f"[{idx}/{len(rows)}] {Path(fpath).name[:40]} samples={p0_samples}->{ext['samples']} "
                f"cos_mean={cos_mean:.4f} cos_min={cos_min:.4f} exact={blob_exact}",
                flush=True,
            )

    if args.limit == 0 and noref:
        # Clear learned_verified, learned_relations, learned groups, and last pass timestamp
        # so frozen dupesift-server will re-run the exact product Level 1 / Route L / grading pass.
        conn.execute("DELETE FROM learned_verified")
        conn.execute("DELETE FROM learned_relations")
        conn.execute("DELETE FROM duplicate_groups WHERE origin = 'learned'")
        conn.execute("DELETE FROM system_metadata WHERE key = 'precise_last_pass_finished_at'")

    conn.commit()
    conn.close()

    wall_s = time.perf_counter() - t_wall0
    cat_cos = np.concatenate(all_cosines) if all_cosines else np.array([], dtype=np.float32)
    cos_summary = {}
    if len(cat_cos) > 0:
        cos_summary = {
            "compared_frames": int(len(cat_cos)),
            "min": float(cat_cos.min()),
            "p1": float(np.percentile(cat_cos, 1)),
            "p5": float(np.percentile(cat_cos, 5)),
            "p10": float(np.percentile(cat_cos, 10)),
            "p25": float(np.percentile(cat_cos, 25)),
            "median": float(np.median(cat_cos)),
            "mean": float(cat_cos.mean()),
            "p75": float(np.percentile(cat_cos, 75)),
            "p95": float(np.percentile(cat_cos, 95)),
            "max": float(cat_cos.max()),
            "frac_lt_0_95": float((cat_cos < 0.95).mean()),
            "frac_lt_0_90": float((cat_cos < 0.90).mean()),
            "frac_lt_0_80": float((cat_cos < 0.80).mean()),
            "frac_lt_0_70": float((cat_cos < 0.70).mean()),
            "frac_lt_0_65": float((cat_cos < 0.65).mean()),
        }

    summary = {
        "src_db": str(args.src_db),
        "onnx": args.onnx.name,
        "input_size": input_size,
        "noref": noref,
        "intra_threads": args.intra_threads,
        "wall_seconds": round(wall_s, 2),
        "totals": {k: round(v, 1) if isinstance(v, float) else v for k, v in totals.items()},
        "cosine_all_frames": cos_summary,
        "files": file_stats,
    }
    out_json = args.out_dir / "extract_summary.json"
    out_json.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print("SUMMARY:", json.dumps({k: v for k, v in summary.items() if k != "files"}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
