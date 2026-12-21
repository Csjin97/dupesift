#!/usr/bin/env python3
"""
Exact HEVC reference-graph sparse decode analysis vs FFmpeg `-skip_frame noref`.

Parses HEVC slice headers emitted by `ffmpeg -c:v copy -bsf:v trace_headers`
together with packet PTS from `ffprobe -show_packets`, reconstructs the exact
per-GOP HEVC reference dependency DAG (using SPS + inline short-term RPS),
and compares:
  - N_total: all coded video frames
  - N_noref: frames decoded under `-skip_frame noref` (also verified directly
             by running `ffmpeg -skip_frame noref -f null -`)
  - N_sparse: minimum frames required to decode the 1 fps uniform sample grid
              (`isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)`) via
              transitive closure over the HEVC reference graph.
"""

import argparse
import json
import os
import re
import subprocess
import time
from collections import deque


# HEVC NAL unit types (ITU-T H.265 Table 7-1)
# Non-reference sub-layer pictures (even types 0, 2, 4, 6, 8) are skipped by `-skip_frame noref`.
NON_REF_NAL_TYPES = {0, 2, 4, 6, 8}  # TRAIL_N, TSA_N, STSA_N, RADL_N, RASL_N
IRAP_NAL_TYPES = {16, 17, 18, 19, 20, 21}  # BLA_*, IDR_W_RADL, IDR_N_LP, CRA_NUT
IDR_NAL_TYPES = {19, 20}
VCL_MAX = 31


def parse_trace_headers(ffmpeg_bin: str, video_path: str):
    """Run trace_headers and parse SPS short-term RPS + per-picture slice headers."""
    t0 = time.perf_counter()
    cmd = [
        ffmpeg_bin,
        "-v", "info",
        "-hide_banner",
        "-nostdin",
        "-i", video_path,
        "-map", "0:v:0",
        "-c:v", "copy",
        "-bsf:v", "trace_headers",
        "-f", "null", "-",
    ]
    proc = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, errors="replace")
    elapsed_s = time.perf_counter() - t0
    if proc.returncode != 0:
        raise RuntimeError(f"trace_headers failed ({proc.returncode}) on {video_path}")

    # Parse SPS fields and slice segment headers.
    log2_max_poc_lsb = 8  # default if not seen
    sps_rps_list = []     # list of dicts: {'neg': [delta,...], 'pos': [delta,...]}
    in_sps = False
    sps_rps_count = 0
    cur_sps_rps_idx = -1
    cur_sps_rps = None

    pictures = []
    in_slice = False
    cur_slice = None

    re_kv = re.compile(r"\]\s+\d+\s+([a-zA-Z0-9_\[\]]+)\s+[01]+\s*=\s*(-?\d+)")

    def finish_slice():
        nonlocal cur_slice
        if cur_slice is not None and cur_slice.get("first_slice_segment_in_pic_flag", 1) == 1:
            pictures.append(cur_slice)
        cur_slice = None

    for line in proc.stderr.splitlines():
        if "Sequence Parameter Set" in line:
            finish_slice()
            in_sps = True
            in_slice = False
            sps_rps_list = []
            cur_sps_rps_idx = -1
            cur_sps_rps = None
            continue
        if "Picture Parameter Set" in line or "Supplemental Enhancement Information" in line or "Video Parameter Set" in line:
            finish_slice()
            in_sps = False
            in_slice = False
            continue
        if "Slice Segment Header" in line:
            finish_slice()
            in_sps = False
            in_slice = True
            cur_slice = {
                "nal_unit_type": None,
                "first_slice_segment_in_pic_flag": 1,
                "slice_type": None,
                "poc_lsb": 0,
                "st_rps_sps_flag": 0,
                "st_rps_idx": 0,
                "inter_ref_pic_set_prediction_flag": 0,
                "neg_deltas": [],
                "pos_deltas": [],
                "neg_used": [],
                "pos_used": [],
                "lt_pocs": [],
            }
            continue

        m = re_kv.search(line)
        if not m:
            continue
        key, val = m.group(1), int(m.group(2))

        if in_sps:
            if key == "log2_max_pic_order_cnt_lsb_minus4":
                log2_max_poc_lsb = val + 4
            elif key == "num_short_term_ref_pic_sets":
                sps_rps_count = val
            elif key.startswith("inter_ref_pic_set_prediction_flag"):
                cur_sps_rps_idx += 1
                cur_sps_rps = {"inter": val, "neg": [], "pos": [], "neg_used": [], "pos_used": []}
                sps_rps_list.append(cur_sps_rps)
            elif key.startswith("num_negative_pics") and cur_sps_rps is not None:
                pass
            elif key.startswith("delta_poc_s0_minus1") and cur_sps_rps is not None:
                cur_sps_rps["neg"].append(val + 1)
            elif key.startswith("used_by_curr_pic_s0_flag") and cur_sps_rps is not None:
                cur_sps_rps["neg_used"].append(val)
            elif key.startswith("delta_poc_s1_minus1") and cur_sps_rps is not None:
                cur_sps_rps["pos"].append(val + 1)
            elif key.startswith("used_by_curr_pic_s1_flag") and cur_sps_rps is not None:
                cur_sps_rps["pos_used"].append(val)
        elif in_slice and cur_slice is not None:
            if key == "nal_unit_type":
                cur_slice["nal_unit_type"] = val
            elif key == "first_slice_segment_in_pic_flag":
                cur_slice["first_slice_segment_in_pic_flag"] = val
            elif key == "slice_type":
                cur_slice["slice_type"] = val
            elif key == "slice_pic_order_cnt_lsb":
                cur_slice["poc_lsb"] = val
            elif key == "short_term_ref_pic_set_sps_flag":
                cur_slice["st_rps_sps_flag"] = val
            elif key == "short_term_ref_pic_set_idx":
                cur_slice["st_rps_idx"] = val
            elif key == "inter_ref_pic_set_prediction_flag":
                cur_slice["inter_ref_pic_set_prediction_flag"] = val
            elif key.startswith("delta_poc_s0_minus1"):
                cur_slice["neg_deltas"].append(val + 1)
            elif key.startswith("used_by_curr_pic_s0_flag"):
                cur_slice["neg_used"].append(val)
            elif key.startswith("delta_poc_s1_minus1"):
                cur_slice["pos_deltas"].append(val + 1)
            elif key.startswith("used_by_curr_pic_s1_flag"):
                cur_slice["pos_used"].append(val)

    finish_slice()
    return {
        "log2_max_poc_lsb": log2_max_poc_lsb,
        "sps_rps_list": sps_rps_list,
        "pictures": pictures,
        "trace_elapsed_s": elapsed_s,
    }


def get_packet_pts(ffprobe_bin: str, video_path: str):
    """Get decode-ordered packet PTS (seconds) and keyframe flags via ffprobe."""
    cmd = [
        ffprobe_bin,
        "-v", "error",
        "-select_streams", "v:0",
        "-show_entries", "packet=pts_time,dts_time,flags",
        "-of", "json",
        video_path,
    ]
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, errors="replace")
    if proc.returncode != 0:
        raise RuntimeError(f"ffprobe packets failed on {video_path}")
    data = json.loads(proc.stdout)
    pts_list = []
    for pkt in data.get("packets", []):
        pts = pkt.get("pts_time")
        if pts is None or pts == "N/A":
            pts = pkt.get("dts_time")
        pts_list.append(float(pts) if pts is not None and pts != "N/A" else None)
    return pts_list


def verify_noref_decoded_count(ffmpeg_bin: str, video_path: str):
    """Directly count frames decoded by `ffmpeg -skip_frame noref`."""
    cmd = [
        ffmpeg_bin,
        "-v", "info",
        "-hide_banner",
        "-nostdin",
        "-skip_frame", "noref",
        "-skip_loop_filter", "all",
        "-threads:v", "2",
        "-i", video_path,
        "-map", "0:v:0",
        "-an",
        "-f", "null", "-",
    ]
    proc = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, errors="replace")
    m = re.findall(r"frame=\s*(\d+)", proc.stderr)
    return int(m[-1]) if m else -1


def analyze_file(ffmpeg_bin: str, ffprobe_bin: str, video_path: str, interval_s: float = 1.0):
    parsed = parse_trace_headers(ffmpeg_bin, video_path)
    pts_list = get_packet_pts(ffprobe_bin, video_path)
    pics = parsed["pictures"]
    max_poc_lsb = 1 << parsed["log2_max_poc_lsb"]
    sps_rps_list = parsed["sps_rps_list"]

    n_total = len(pics)
    if n_total == 0:
        raise RuntimeError(f"No pictures parsed in {video_path}")

    # Assign full POC per HEVC 8.3.1 and build reference edges (decode_idx -> set of ref decode_idx).
    # Track active POC -> decode_idx map (reset on IDR; kept across CRA/open-GOP).
    prev_poc_msb = 0
    prev_poc_lsb = 0
    poc_to_idx = {}
    deps = [set() for _ in range(n_total)]
    gops = []
    cur_gop_len = 0

    n_non_ref_nal = 0
    n_i = 0
    n_p = 0
    n_b = 0
    unresolved_refs = 0

    for idx, pic in enumerate(pics):
        nal = pic["nal_unit_type"]
        stype = pic["slice_type"]
        if stype == 2:
            n_i += 1
        elif stype == 1:
            n_p += 1
        elif stype == 0:
            n_b += 1

        if nal in NON_REF_NAL_TYPES:
            n_non_ref_nal += 1

        is_idr = nal in IDR_NAL_TYPES
        is_irap = nal in IRAP_NAL_TYPES

        if is_irap:
            if cur_gop_len > 0:
                gops.append(cur_gop_len)
            cur_gop_len = 1
        else:
            cur_gop_len += 1

        if is_idr:
            poc = 0
            prev_poc_msb = 0
            prev_poc_lsb = 0
            poc_to_idx.clear()
        else:
            poc_lsb = pic["poc_lsb"]
            if (poc_lsb < prev_poc_lsb) and ((prev_poc_lsb - poc_lsb) >= (max_poc_lsb // 2)):
                poc_msb = prev_poc_msb + max_poc_lsb
            elif (poc_lsb > prev_poc_lsb) and ((poc_lsb - prev_poc_lsb) > (max_poc_lsb // 2)):
                poc_msb = prev_poc_msb - max_poc_lsb
            else:
                poc_msb = prev_poc_msb
            poc = poc_msb + poc_lsb
            # Update prevTid0Pic for non-RASL/RADL/sub-layer non-ref pictures
            if nal not in NON_REF_NAL_TYPES and nal not in {6, 7, 8, 9}:
                prev_poc_msb = poc_msb
                prev_poc_lsb = poc_lsb

        # Resolve short-term RPS deltas (cumulative from poc).
        if pic["st_rps_sps_flag"] == 1 and pic["st_rps_idx"] < len(sps_rps_list):
            rps = sps_rps_list[pic["st_rps_idx"]]
            neg_deltas = rps["neg"]
            pos_deltas = rps["pos"]
            neg_used = rps["neg_used"]
            pos_used = rps["pos_used"]
        else:
            neg_deltas = pic["neg_deltas"]
            pos_deltas = pic["pos_deltas"]
            neg_used = pic["neg_used"]
            pos_used = pic["pos_used"]

        # Only non-I slices have reference dependencies.
        if stype != 2:
            cur = poc
            for i, d in enumerate(neg_deltas):
                cur -= d
                used = neg_used[i] if i < len(neg_used) else 1
                if used:
                    ref_idx = poc_to_idx.get(cur)
                    if ref_idx is not None:
                        deps[idx].add(ref_idx)
                    else:
                        unresolved_refs += 1
            cur = poc
            for i, d in enumerate(pos_deltas):
                cur += d
                used = pos_used[i] if i < len(pos_used) else 1
                if used:
                    ref_idx = poc_to_idx.get(cur)
                    if ref_idx is not None:
                        deps[idx].add(ref_idx)
                    else:
                        unresolved_refs += 1

        # Record this picture in DPB map if it can be referenced.
        if nal not in NON_REF_NAL_TYPES:
            poc_to_idx[poc] = idx

    if cur_gop_len > 0:
        gops.append(cur_gop_len)

    # Match packet PTS to pictures (decode order).
    # Sort by PTS to replicate FFmpeg's presentation-order `select` filter!
    if len(pts_list) != n_total:
        # Fallback: truncate/pad to min
        m = min(len(pts_list), n_total)
        order = sorted(range(m), key=lambda i: (pts_list[i] if pts_list[i] is not None else float(i)))
    else:
        order = sorted(range(n_total), key=lambda i: (pts_list[i] if pts_list[i] is not None else float(i)))

    # 1) Exact 1 fps target selection over ALL frames (ideal target timestamps)
    targets_all = []
    prev_t = None
    for i in order:
        t = pts_list[i]
        if t is None:
            continue
        if prev_t is None or t >= prev_t + interval_s - 1e-9:
            targets_all.append(i)
            prev_t = t

    # 2) Exact 1 fps target selection over `-skip_frame noref` frames (what product actually selects!)
    targets_noref = []
    prev_t = None
    for i in order:
        if pics[i]["nal_unit_type"] in NON_REF_NAL_TYPES:
            continue
        t = pts_list[i]
        if t is None:
            continue
        if prev_t is None or t >= prev_t + interval_s - 1e-9:
            targets_noref.append(i)
            prev_t = t

    def transitive_closure(target_indices):
        needed = set(target_indices)
        q = deque(target_indices)
        while q:
            u = q.popleft()
            for v in deps[u]:
                if v not in needed:
                    needed.add(v)
                    q.append(v)
        return needed

    needed_all = transitive_closure(targets_all)
    needed_noref = transitive_closure(targets_noref)

    # Also compute how many frames are actually referenced by ANY frame (vs NAL header non-ref).
    n_noref_by_nal = n_total - n_non_ref_nal
    n_noref_ffmpeg = verify_noref_decoded_count(ffmpeg_bin, video_path)

    gops_sorted = sorted(gops)
    mean_gop = sum(gops) / len(gops) if gops else 0.0
    med_gop = gops_sorted[len(gops_sorted) // 2] if gops_sorted else 0
    max_gop = max(gops) if gops else 0

    return {
        "file": os.path.basename(video_path),
        "size_mib": round(os.path.getsize(video_path) / (1024 * 1024), 2),
        "n_total": n_total,
        "n_i": n_i,
        "n_p": n_p,
        "n_b": n_b,
        "n_non_ref_nal": n_non_ref_nal,
        "n_noref_by_nal": n_noref_by_nal,
        "n_noref_ffmpeg": n_noref_ffmpeg,
        "noref_frac_of_total": round(n_noref_by_nal / n_total, 4),
        "n_targets_1fps_all": len(targets_all),
        "n_sparse_all": len(needed_all),
        "n_targets_1fps_noref": len(targets_noref),
        "n_sparse_noref": len(needed_noref),
        "redundant_vs_noref_all_targets": round((n_noref_by_nal - len(needed_all)) / n_noref_by_nal, 4) if n_noref_by_nal else 0.0,
        "redundant_vs_noref_product_targets": round((n_noref_by_nal - len(needed_noref)) / n_noref_by_nal, 4) if n_noref_by_nal else 0.0,
        "sparse_vs_total_savings": round((n_total - len(needed_all)) / n_total, 4),
        "gop_count": len(gops),
        "gop_mean_frames": round(mean_gop, 1),
        "gop_median_frames": med_gop,
        "gop_max_frames": max_gop,
        "unresolved_refs": unresolved_refs,
        "trace_headers_s": round(parsed["trace_elapsed_s"], 3),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ffmpeg", required=True)
    ap.add_argument("--ffprobe", required=True)
    ap.add_argument("--out-json", required=True)
    ap.add_argument("files", nargs="+")
    args = ap.parse_args()

    results = []
    for path in args.files:
        print(f"Analyzing {os.path.basename(path)} ...", flush=True)
        res = analyze_file(args.ffmpeg, args.ffprobe, path)
        results.append(res)
        print(
            f"  total={res['n_total']} noref_nal={res['n_noref_by_nal']} (ffmpeg={res['n_noref_ffmpeg']}) "
            f"sparse_prod={res['n_sparse_noref']} redundant_vs_noref={res['redundant_vs_noref_product_targets']*100:.1f}% "
            f"gop_mean={res['gop_mean_frames']} unresolved={res['unresolved_refs']} trace={res['trace_headers_s']}s",
            flush=True,
        )

    os.makedirs(os.path.dirname(os.path.abspath(args.out_json)), exist_ok=True)
    with open(args.out_json, "w", encoding="utf-8") as f:
        json.dump(results, f, indent=2)
    print(f"Wrote {args.out_json}")


if __name__ == "__main__":
    main()
