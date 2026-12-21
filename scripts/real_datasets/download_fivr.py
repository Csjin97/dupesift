"""Download and ground-truth generation script for FIVR-200K subset.

Selects 10 queries (~846 videos) spanning ND (near-duplicate), DS (duplicate scene),
CS (complementary scene), and IS (incident scene).
Downloads videos politely via yt-dlp capped at 480p, enforces size caps,
detects bot-blocking, and writes probe-compatible ground truth.
"""

import argparse
import json
from pathlib import Path
from typing import Dict, List

try:
    from . import common
    from .common import normalize_ground_truth
except ImportError:
    import common
    from common import normalize_ground_truth

# 11 queries confirmed alive via oEmbed, selected for balanced representation of ND, DS, CS, and IS
SELECTED_QUERIES = [
    "NUaRDrYi1sw",
    "V_QD1cKljf0",
    "6HDNDzqfwq8",
    "8jV2KxDjRCA",
    "wp9A5GPnEOs",
    "jLXt80ZtWyA",
    "3ei-VfSpxvA",
    "9aqU9UiDBD4",
    "K_ZCc46lJBk",
    "OTNDjvvtPF8",
    "UEqsykDyXus",
]


def load_fivr_metadata(repo_dataset_dir: Path) -> Dict[str, Dict[str, List[str]]]:
    """Load FIVR annotation.json from repository."""
    anno_file = repo_dataset_dir / "annotation.json"
    if not anno_file.exists():
        raise FileNotFoundError(f"Missing {anno_file}")

    with open(anno_file, "r", encoding="utf-8") as f:
        anno = json.load(f)

    return anno


def generate_ground_truth(
    data_dir: Path,
    selected_queries: List[str],
    anno: Dict[str, Dict[str, List[str]]],
    download_results: Dict[str, Dict],
) -> Path:
    """Generate probe-compatible ground_truth.json containing positive & hard-negative pairs."""
    downloaded_ids = {
        vid for vid, res in download_results.items()
        if res.get("success") and res.get("file_path") and Path(res["file_path"]).exists()
    }

    per_query_data = {}
    flat_positive_pairs = []
    flat_hard_negative_pairs = []

    for q in selected_queries:
        q_downloaded = q in downloaded_ids
        labels = anno.get(q, {})

        q_positives = []
        q_hard_negatives = []
        q_labels = {}

        # ND is positive (near-duplicate)
        for vid in labels.get("ND", []):
            if vid in downloaded_ids:
                q_positives.append(vid)
                q_labels[vid] = "ND"
                if q_downloaded:
                    flat_positive_pairs.append({
                        "query_id": q,
                        "target_id": vid,
                        "label": "ND",
                    })

        # Keep the legacy bucket; DS is a clip positive, CS/IS are negatives.
        for cat in ["DS", "CS", "IS"]:
            for vid in labels.get(cat, []):
                if vid in downloaded_ids:
                    q_hard_negatives.append(vid)
                    q_labels[vid] = cat
                    if q_downloaded:
                        flat_hard_negative_pairs.append({
                            "query_id": q,
                            "target_id": vid,
                            "label": cat,
                        })

        per_query_data[q] = {
            "query_downloaded": q_downloaded,
            "positives_nd": q_positives,
            "hard_negatives": q_hard_negatives,
            "labels": q_labels,
        }

    gt_data = {
        "dataset": "FIVR-200K",
        "subset": "10_queries_incident_hard_negatives",
        "label_semantics": {
            "positive": "ND near-duplicate and DS duplicate-scene/clip pairs",
            "hard_negative": "CS complementary-scene and IS incident-scene pairs",
            "pair_resolution": "Unique unordered pairs; DS+CS resolves to DS; other label conflicts are rejected. Original annotations are retained separately.",
            "legacy_storage": "positive_pairs stores ND; hard_negative_pairs stores DS, CS, IS. DS is scored as a clip positive.",
            "note": "Only includes pairs where BOTH query and target video downloaded successfully."
        },
        "total_selected_queries": len(selected_queries),
        "total_downloaded_videos": len(downloaded_ids),
        "total_usable_positive_pairs": len(flat_positive_pairs),
        "total_usable_hard_negative_pairs": len(flat_hard_negative_pairs),
        "queries": per_query_data,
        "positive_pairs": flat_positive_pairs,
        "hard_negative_pairs": flat_hard_negative_pairs,
    }

    gt_data = normalize_ground_truth(gt_data, "fivr")
    gt_path = data_dir / "ground_truth.json"
    with open(gt_path, "w", encoding="utf-8") as f:
        json.dump(gt_data, f, indent=2)

    return gt_path


def main():
    parser = argparse.ArgumentParser(description="Download polite FIVR-200K subset and generate ground truth.")
    parser.add_argument(
        "--data-dir",
        type=Path,
        default=Path(__file__).resolve().parents[2] / "data/eval/real/fivr",
        help="Root output directory for FIVR dataset files",
    )
    parser.add_argument(
        "--fivr-repo",
        type=Path,
        default=None,
        help="Path to cloned FIVR-200K repo. Defaults to <data-dir>/repo if present.",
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
        help="Only prepare manifests and print statistics without downloading.",
    )

    args = parser.parse_args()
    data_dir = args.data_dir.resolve()
    repo_dir = (args.fivr_repo or (data_dir / "repo")).resolve()
    dataset_dir = repo_dir / "dataset"

    data_dir.mkdir(parents=True, exist_ok=True)
    video_dir = data_dir / "videos"
    video_dir.mkdir(parents=True, exist_ok=True)
    archive_file = data_dir / "archive.txt"
    results_file = data_dir / "download_results.json"
    manifest_file = data_dir / "manifest_requested.json"

    print(f"Loading FIVR metadata from {dataset_dir}...")
    anno = load_fivr_metadata(dataset_dir)

    # Collect unique videos
    requested_videos: Dict[str, Dict] = {}
    nd_count, ds_count, cs_count, is_count = 0, 0, 0, 0

    for q in SELECTED_QUERIES:
        if q not in anno:
            continue
        labels = anno[q]
        if q not in requested_videos:
            requested_videos[q] = {
                "video_id": q,
                "is_query": True,
                "roles": ["query"],
            }

        for cat in ["ND", "DS", "CS", "IS"]:
            for vid in labels.get(cat, []):
                if vid not in requested_videos:
                    requested_videos[vid] = {
                        "video_id": vid,
                        "is_query": vid in SELECTED_QUERIES,
                        "roles": [f"{q}:{cat}"],
                    }
                else:
                    requested_videos[vid]["roles"].append(f"{q}:{cat}")

    for q in SELECTED_QUERIES:
        labels = anno.get(q, {})
        nd_count += len(labels.get("ND", []))
        ds_count += len(labels.get("DS", []))
        cs_count += len(labels.get("CS", []))
        is_count += len(labels.get("IS", []))

    print(f"Selected {len(SELECTED_QUERIES)} queries:")
    for q in SELECTED_QUERIES:
        print(f"  - {q}")
    print(f"Total labelled targets: ND={nd_count}, DS={ds_count}, CS={cs_count}, IS={is_count}")
    print(f"Total unique videos to download: {len(requested_videos)}")

    manifest_data = {
        "selected_queries": SELECTED_QUERIES,
        "total_unique_videos": len(requested_videos),
        "label_counts": {
            "ND": nd_count,
            "DS": ds_count,
            "CS": cs_count,
            "IS": is_count,
        },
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

    domain_blocked = False
    max_bytes = int(args.max_gb * 1024 * 1024 * 1024)

    print("\nStarting polite downloads...")
    for idx, (vid, vinfo) in enumerate(requested_videos.items(), 1):
        # Check total size cap across real eval
        current_size = common.get_dir_size(data_dir.parent)
        if current_size >= max_bytes:
            print(f"[STOP] Hard cap of {args.max_gb} GB reached ({current_size / (1024**3):.2f} GB). Stopping downloads.")
            download_results[vid] = {
                "success": False,
                "status": "cap_reached",
                "error": "Hard cap reached",
                "file_path": None,
                "file_size": 0,
            }
            continue

        if domain_blocked:
            print(f"[{idx}/{len(requested_videos)}] Skipping {vid} (YouTube is blocked)")
            if vid not in download_results:
                download_results[vid] = {
                    "success": False,
                    "status": "blocked",
                    "error": "Skipped because YouTube is blocked",
                    "file_path": None,
                    "file_size": 0,
                }
            continue

        # Check if already processed
        if vid in download_results:
            if download_results[vid].get("success"):
                fpath = download_results[vid].get("file_path")
                if fpath and Path(fpath).exists():
                    print(f"[{idx}/{len(requested_videos)}] Already downloaded: {vid}")
                    continue
            elif download_results[vid].get("status") == "unavailable":
                print(f"[{idx}/{len(requested_videos)}] Already known unavailable: {vid}")
                continue

        out_stem = video_dir / vid
        print(f"[{idx}/{len(requested_videos)}] Downloading {vid}...")
        res = common.download_one(
            url_or_id=vid,
            output_stem=out_stem,
            archive_path=archive_file,
            ffmpeg_path=ffmpeg,
            rate_limit=args.rate_limit,
        )

        download_results[vid] = res
        print(f"  -> status={res['status']}, size={res['file_size']/(1024*1024):.2f}MB, success={res['success']}")

        if res["status"] == "blocked":
            print(f"[WARNING] YouTube reported blocking ({res.get('error')})! Halting further requests.")
            domain_blocked = True

        # Save results and update ground truth periodically
        with open(results_file, "w", encoding="utf-8") as f:
            json.dump(download_results, f, indent=2)

        if idx % 25 == 0:
            generate_ground_truth(
                data_dir=data_dir,
                selected_queries=SELECTED_QUERIES,
                anno=anno,
                download_results=download_results,
            )

    # Final ground truth generation
    gt_file = generate_ground_truth(
        data_dir=data_dir,
        selected_queries=SELECTED_QUERIES,
        anno=anno,
        download_results=download_results,
    )
    print(f"\nGround truth generated at: {gt_file}")

    downloaded_count = sum(1 for r in download_results.values() if r.get("success"))
    total_size = sum(r.get("file_size", 0) for r in download_results.values() if r.get("success"))
    print("\n=== FIVR DOWNLOAD SUMMARY ===")
    print(f"Requested videos: {len(requested_videos)}")
    print(f"Successfully downloaded: {downloaded_count} ({downloaded_count/len(requested_videos)*100:.1f}%)")
    print(f"Total downloaded size: {total_size / (1024**3):.2f} GB")
    print(f"Ground truth written to: {gt_file}")


if __name__ == "__main__":
    main()
