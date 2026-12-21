"""Download and ground-truth generation script for VCSL test-split subset.

Selects 9 query sets from VCSL test split (~115 videos / ~7.5 hours duration),
downloads videos politely via yt-dlp capped at 480p, enforces size caps,
detects bot-blocking, and writes probe-compatible ground truth.
"""

import argparse
import csv
import json
from pathlib import Path
from typing import Dict, List, Tuple

# Support importing common from either local dir or relative path
try:
    from . import common
    from .common import canonical_pair, normalize_ground_truth
except ImportError:
    import common
    from common import canonical_pair, normalize_ground_truth

SELECTED_QUERY_SET_PREFIXES = [
    "ac92d0ea",  # news (13 videos, 0.2h, Bilibili)
    "71b46673",  # sports (15 videos, 0.2h, Bilibili)
    "166195ba",  # music videos (5 videos, 0.4h, Bilibili)
    "d71408e3",  # games (13 videos, 0.6h, YouTube)
    "78cb6c2d",  # sports (5 videos, 0.6h, Bilibili)
    "f2998a31",  # variety show / PiP (13 videos, 1.1h, YouTube)
    "ff20c83f",  # TV series (9 videos, 1.1h, YouTube)
    "aa2783f1",  # animation (18 videos, 1.6h, YouTube)
    "574f2f0a",  # TV series (24 videos, 1.7h, YouTube)
]


def load_vcsl_metadata(repo_data_dir: Path) -> Tuple[Dict, Dict, Dict, List[str]]:
    """Load VCSL annotation files from the cloned repository data directory."""
    split_meta_file = repo_data_dir / "split_meta_pairs.json"
    frames_file = repo_data_dir / "frames_all.csv"
    urls_file = repo_data_dir / "videos_url_uuid.csv"

    if not split_meta_file.exists():
        raise FileNotFoundError(f"Missing {split_meta_file}")
    if not frames_file.exists():
        raise FileNotFoundError(f"Missing {frames_file}")
    if not urls_file.exists():
        raise FileNotFoundError(f"Missing {urls_file}")

    with open(split_meta_file, "r", encoding="utf-8") as f:
        split_meta = json.load(f)

    durations: Dict[str, float] = {}
    with open(frames_file, "r", encoding="utf-8") as f:
        reader = csv.reader(f)
        header = next(reader)
        for r in reader:
            if len(r) >= 3:
                try:
                    durations[r[0]] = float(r[2])
                except ValueError:
                    pass

    urls: Dict[str, str] = {}
    with open(urls_file, "r", encoding="utf-8") as f:
        reader = csv.reader(f)
        header = next(reader)
        for r in reader:
            if len(r) >= 2:
                urls[r[1]] = r[0]

    test_split = split_meta.get("test", {})
    matched_query_sets: List[str] = []
    for prefix in SELECTED_QUERY_SET_PREFIXES:
        for full_key in test_split:
            if full_key.startswith(prefix):
                matched_query_sets.append(full_key)
                break

    return split_meta, durations, urls, matched_query_sets


def generate_ground_truth(
    data_dir: Path,
    repo_data_dir: Path,
    download_results: Dict[str, Dict],
    matched_query_sets: List[str],
    split_meta: Dict,
) -> Path:
    """Generate probe-compatible ground_truth.json containing positive & negative pairs."""
    label_file = repo_data_dir / "label_file_uuid_total.json"
    pair_file_test = repo_data_dir / "pair_file_test.csv"

    with open(label_file, "r", encoding="utf-8") as f:
        gt_boxes = json.load(f)
    annotated_pairs = {canonical_pair(*key.split("-")) for key in gt_boxes}

    downloaded_uuids = {
        uuid for uuid, res in download_results.items()
        if res.get("success") and res.get("file_path") and Path(res["file_path"]).exists()
    }

    test_meta = split_meta.get("test", {})

    # Collect positive pairs for the selected query sets
    positive_pairs = []
    for qset in matched_query_sets:
        pairs = test_meta.get(qset, [])
        for p in pairs:
            u1, u2 = p.split("-")
            pair_key = f"{u1}-{u2}"
            # Both videos must be successfully downloaded
            if u1 in downloaded_uuids and u2 in downloaded_uuids:
                boxes = gt_boxes.get(pair_key, [])
                positive_pairs.append({
                    "query_id": u1,
                    "reference_id": u2,
                    "query_set": qset,
                    "boxes": boxes,  # [x1, y1, x2, y2]
                })

    # Collect negative pairs from pair_file_test.csv for the downloaded videos
    negative_pairs = []
    if pair_file_test.exists():
        with open(pair_file_test, "r", encoding="utf-8") as f:
            reader = csv.reader(f)
            next(reader)
            for r in reader:
                if len(r) >= 2:
                    q, ref = r[0], r[1]
                    pair_key = f"{q}-{ref}"
                    # Negative pair is one not present in gt_boxes
                    if canonical_pair(q, ref) not in annotated_pairs:
                        if q in downloaded_uuids and ref in downloaded_uuids:
                            negative_pairs.append({
                                "query_id": q,
                                "reference_id": ref,
                            })

    gt_data = {
        "dataset": "VCSL",
        "split": "test_subset",
        "label_semantics": {
            "positive": "Annotated copy pairs, counted once per unordered pair",
            "negative": "Unannotated test pairs, counted once per unordered pair",
            "self_pairs": "Excluded from scoring; excluded_self_pairs counts original rows",
        },
        "query_sets": matched_query_sets,
        "segment_axis_convention": {
            "x": "query segment (x1=start_s, x2=end_s)",
            "y": "reference segment (y1=start_s, y2=end_s)",
            "box_format": "[x1, y1, x2, y2]",
            "note": "Verified from vcsl/vta.py: infringe_box_list is [query_min, refer_min, query_max, refer_max]."
        },
        "total_downloaded_videos": len(downloaded_uuids),
        "total_positive_pairs": len(positive_pairs),
        "total_negative_pairs": len(negative_pairs),
        "positive_pairs": positive_pairs,
        "negative_pairs": negative_pairs,
    }

    gt_data = normalize_ground_truth(gt_data, "vcsl")
    gt_path = data_dir / "ground_truth.json"
    with open(gt_path, "w", encoding="utf-8") as f:
        json.dump(gt_data, f, indent=2)

    return gt_path


def main():
    parser = argparse.ArgumentParser(description="Download polite VCSL test subset and generate ground truth.")
    parser.add_argument(
        "--data-dir",
        type=Path,
        default=Path(__file__).resolve().parents[2] / "data/eval/real/vcsl",
        help="Root output directory for VCSL dataset files",
    )
    parser.add_argument(
        "--vcsl-repo",
        type=Path,
        default=None,
        help="Path to cloned VCSL repo. Defaults to <data-dir>/repo if present.",
    )
    parser.add_argument(
        "--max-gb",
        type=float,
        default=15.0,
        help="Hard cap on total downloaded size in GB (shared across real eval).",
    )
    parser.add_argument(
        "--rate-limit",
        type=int,
        default=common.DEFAULT_RATE_LIMIT,
        help="Download rate limit in bytes/sec.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Only prepare manifests and check availability without downloading.",
    )

    args = parser.parse_args()
    data_dir = args.data_dir.resolve()
    repo_dir = (args.vcsl_repo or (data_dir / "repo")).resolve()
    repo_data_dir = repo_dir / "data"

    data_dir.mkdir(parents=True, exist_ok=True)
    video_dir = data_dir / "videos"
    video_dir.mkdir(parents=True, exist_ok=True)
    archive_file = data_dir / "archive.txt"
    results_file = data_dir / "download_results.json"
    manifest_file = data_dir / "manifest_requested.json"

    print(f"Loading VCSL metadata from {repo_data_dir}...")
    split_meta, durations, urls, matched_query_sets = load_vcsl_metadata(repo_data_dir)

    # Gather requested video UUIDs
    test_split = split_meta["test"]
    requested_videos: Dict[str, Dict] = {}
    pair_count = 0
    for qset in matched_query_sets:
        pairs = test_split.get(qset, [])
        for p in pairs:
            pair_count += 1
            u1, u2 = p.split("-")
            for u in [u1, u2]:
                if u not in requested_videos:
                    url = urls.get(u, "")
                    requested_videos[u] = {
                        "uuid": u,
                        "url": url,
                        "domain": common.get_domain(url),
                        "duration_s": durations.get(u, 0.0),
                        "query_sets": [qset],
                    }
                else:
                    if qset not in requested_videos[u]["query_sets"]:
                        requested_videos[u]["query_sets"].append(qset)

    total_requested_duration_s = sum(v["duration_s"] for v in requested_videos.values())
    print(f"Selected {len(matched_query_sets)} query sets:")
    for qs in matched_query_sets:
        print(f"  - {qs}")
    print(f"Total positive pairs in selection: {pair_count}")
    print(f"Total unique videos to download: {len(requested_videos)} ({total_requested_duration_s/3600.0:.2f} hours)")

    manifest_data = {
        "query_sets": matched_query_sets,
        "total_pairs": pair_count,
        "total_videos": len(requested_videos),
        "total_duration_hours": total_requested_duration_s / 3600.0,
        "videos": requested_videos,
    }
    with open(manifest_file, "w", encoding="utf-8") as f:
        json.dump(manifest_data, f, indent=2)

    if args.dry_run:
        print("Dry run complete. Manifest written to", manifest_file)
        return

    # Load existing results if resuming
    download_results: Dict[str, Dict] = {}
    if results_file.exists():
        try:
            with open(results_file, "r", encoding="utf-8") as f:
                download_results = json.load(f)
        except Exception:
            download_results = {}

    ffmpeg = common.find_ffmpeg()
    print(f"Using ffmpeg: {ffmpeg}")

    # Track domain blocks
    domain_blocked: Dict[str, bool] = {"youtube": False, "bilibili": False, "other": False}
    max_bytes = int(args.max_gb * 1024 * 1024 * 1024)

    print("\nStarting polite downloads...")
    for idx, (uuid, vinfo) in enumerate(requested_videos.items(), 1):
        url = vinfo["url"]
        domain = vinfo["domain"]

        # Check total size cap across real eval
        current_size = common.get_dir_size(data_dir.parent)
        if current_size >= max_bytes:
            print(f"[STOP] Hard cap of {args.max_gb} GB reached ({current_size / (1024**3):.2f} GB). Stopping downloads.")
            download_results[uuid] = {
                "success": False,
                "status": "cap_reached",
                "error": "Hard cap reached",
                "file_path": None,
                "file_size": 0,
            }
            continue

        if domain_blocked.get(domain, False):
            print(f"[{idx}/{len(requested_videos)}] Skipping {uuid} ({domain} is blocked)")
            if uuid not in download_results:
                download_results[uuid] = {
                    "success": False,
                    "status": "blocked",
                    "error": f"Skipped because {domain} is blocked",
                    "file_path": None,
                    "file_size": 0,
                }
            continue

        # Check if already processed
        if uuid in download_results and download_results[uuid].get("success"):
            fpath = download_results[uuid].get("file_path")
            if fpath and Path(fpath).exists():
                print(f"[{idx}/{len(requested_videos)}] Already downloaded: {uuid}")
                continue

        if not url:
            print(f"[{idx}/{len(requested_videos)}] Missing URL for {uuid}")
            download_results[uuid] = {
                "success": False,
                "status": "unavailable",
                "error": "URL missing in metadata",
                "file_path": None,
                "file_size": 0,
            }
            continue

        out_stem = video_dir / uuid
        print(f"[{idx}/{len(requested_videos)}] Downloading {uuid} ({domain}, ~{vinfo['duration_s']:.0f}s)...")
        res = common.download_one(
            url_or_id=url,
            output_stem=out_stem,
            archive_path=archive_file,
            ffmpeg_path=ffmpeg,
            rate_limit=args.rate_limit,
        )

        download_results[uuid] = res
        print(f"  -> status={res['status']}, size={res['file_size']/(1024*1024):.2f}MB, success={res['success']}")

        if res["status"] == "blocked":
            print(f"[WARNING] {domain} reported blocking ({res.get('error')})! Halting further requests to {domain}.")
            domain_blocked[domain] = True

        # Save results periodically
        with open(results_file, "w", encoding="utf-8") as f:
            json.dump(download_results, f, indent=2)

    # Final summary and ground truth generation
    gt_file = generate_ground_truth(
        data_dir=data_dir,
        repo_data_dir=repo_data_dir,
        download_results=download_results,
        matched_query_sets=matched_query_sets,
        split_meta=split_meta,
    )
    print(f"\nGround truth generated at: {gt_file}")

    # Print summary statistics
    downloaded_count = sum(1 for r in download_results.values() if r.get("success"))
    total_size = sum(r.get("file_size", 0) for r in download_results.values() if r.get("success"))
    print("\n=== VCSL DOWNLOAD SUMMARY ===")
    print(f"Requested videos: {len(requested_videos)}")
    print(f"Successfully downloaded: {downloaded_count} ({downloaded_count/len(requested_videos)*100:.1f}%)")
    print(f"Total downloaded size: {total_size / (1024**3):.2f} GB")
    print(f"Ground truth written to: {gt_file}")


if __name__ == "__main__":
    main()
