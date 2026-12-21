"""Common utilities for downloading and processing real-world copy datasets.

Provides polite yt-dlp invocation, rate limiting, domain-level bot-block
detection, disk usage cap enforcement, and structured result logging.
"""

import hashlib
import json
import os
import shutil
import sys
from collections import defaultdict
from pathlib import Path
from typing import Dict, Optional, Tuple

import yt_dlp

try:
    import psutil
    p = psutil.Process()
    if sys.platform == "win32":
        p.nice(psutil.BELOW_NORMAL_PRIORITY_CLASS)
    else:
        p.nice(10)
except Exception:
    pass

ROOT = Path(__file__).resolve().parents[2]


def read_json(path):
    return json.loads(Path(path).read_text(encoding='utf-8-sig'))


def output_path(path):
    """Raw outputs stay in ignored local storage of this checkout."""
    path = Path(path).resolve()
    if not any(path.is_relative_to(root.resolve()) for root in
               (ROOT / 'data' / 'eval', ROOT / 'test-results')):
        raise ValueError('Raw outputs must be under this checkout data/eval or test-results')
    path.parent.mkdir(parents=True, exist_ok=True)
    return path


def write_json(path, value):
    output_path(path).write_text(json.dumps(value, indent=2), encoding='utf-8')


def sha256(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


HARD_CAP_BYTES = 15 * 1024 * 1024 * 1024  # 15 GB
DEFAULT_RATE_LIMIT = 5 * 1024 * 1024      # 5 MB/s
DEFAULT_SLEEP_BETWEEN_VIDEOS = 2.0        # seconds
DEFAULT_SLEEP_BETWEEN_REQUESTS = 1.0      # seconds


def canonical_pair(a: str, b: str) -> Tuple[str, str]:
    return (min(a, b), max(a, b))


def normalize_ground_truth(gt: dict, dataset: str) -> dict:
    """Resolve annotations into unique unordered pairs before any scoring."""
    fivr = dataset.lower().startswith("fivr")
    negative_key = "hard_negative_pairs" if fivr else "negative_pairs"
    target_key = "target_id" if fivr else "reference_id"
    keys = ("positive_pairs", negative_key)
    original = gt.get("original_annotations", {key: gt[key] for key in keys})
    grouped = defaultdict(list)
    excluded = 0
    for key in keys:
        for row in original[key]:
            pair = canonical_pair(row["query_id"], row[target_key])
            if not fivr and pair[0] == pair[1]:
                excluded += 1
                continue
            label = row.get("label", "ND") if fivr else ("positive" if key == keys[0] else "negative")
            if fivr and (label not in {"ND", "DS", "CS", "IS"} or
                         (key == "positive_pairs") != (label == "ND")):
                raise ValueError(f"Invalid FIVR label placement for {pair}: {label}")
            grouped[pair].append((label, row))
    result = {**gt, "original_annotations": original, "excluded_self_pairs": excluded}
    for key in keys:
        result[key] = []
    for pair, annotations in grouped.items():
        labels = {label for label, _ in annotations}
        if fivr and labels == {"DS", "CS"}:
            label = "DS"
        elif len(labels) == 1:
            label = next(iter(labels))
        else:
            raise ValueError(f"Conflicting {dataset} labels for {pair}: {sorted(labels)}")
        row = dict(next(row for candidate, row in annotations if candidate == label))
        key = keys[0] if label in ("ND", "positive") else negative_key
        result[key].append(row)
    if fivr:
        result["total_usable_positive_pairs"] = len(result[keys[0]])
        result["total_usable_hard_negative_pairs"] = len(result[negative_key])
    else:
        result["total_positive_pairs"] = len(result[keys[0]])
        result["total_negative_pairs"] = len(result[negative_key])
    return result


def find_ffmpeg() -> Optional[str]:
    """Locate ffmpeg binary in repo vendor dir or environment."""
    env_dir = os.environ.get("DUPESIFT_FFMPEG_DIR")
    if env_dir:
        cand = Path(env_dir) / ("ffmpeg.exe" if sys.platform == "win32" else "ffmpeg")
        if cand.exists():
            return str(cand)

    # Check vendor dir relative to repo roots
    for base in [Path.cwd(), Path(__file__).resolve().parents[2]]:
        vendor_cand = base / "vendor" / "ffmpeg" / "windows-x86_64" / "ffmpeg.exe"
        if vendor_cand.exists():
            return str(vendor_cand)

    which = shutil.which("ffmpeg")
    return which


def classify_error(err_str: str) -> str:
    """Classify yt-dlp error string into blocked, unavailable, or other."""
    err_lower = err_str.lower()
    if any(k in err_lower for k in ["429", "too many requests", "bot", "captcha", "precondition failed", "412", "forbidden", "403"]):
        return "blocked"
    if any(k in err_lower for k in ["unavailable", "removed", "private", "not found", "404", "terminated", "deleted"]):
        return "unavailable"
    return "failed"


def get_domain(url_or_id: str) -> str:
    """Return 'youtube', 'bilibili', or 'other' from URL or ID."""
    if "bilibili.com" in url_or_id:
        return "bilibili"
    if "youtube.com" in url_or_id or "youtu.be" in url_or_id:
        return "youtube"
    # Plain 11-char ID is typically YouTube
    if len(url_or_id) == 11 and not url_or_id.startswith("http"):
        return "youtube"
    return "other"


def get_dir_size(dir_path: Path) -> int:
    """Calculate total size of all regular files under dir_path."""
    if not dir_path.exists():
        return 0
    total = 0
    for p in dir_path.rglob("*"):
        if p.is_file():
            total += p.stat().st_size
    return total


def download_one(
    url_or_id: str,
    output_stem: Path,
    archive_path: Path,
    ffmpeg_path: Optional[str] = None,
    rate_limit: int = DEFAULT_RATE_LIMIT,
    sleep_requests: float = DEFAULT_SLEEP_BETWEEN_REQUESTS,
    sleep_interval: float = DEFAULT_SLEEP_BETWEEN_VIDEOS,
    height_cap: int = 480,
) -> Dict[str, any]:
    """Download one video politely using yt-dlp.

    Returns dict with keys:
      success: bool
      status: 'downloaded' | 'already_downloaded' | 'unavailable' | 'blocked' | 'failed'
      error: Optional[str]
      file_path: Optional[str]
      file_size: int
      duration_s: Optional[float]
    """
    output_template = f"{output_stem}.%(ext)s"
    target_dir = output_stem.parent
    target_dir.mkdir(parents=True, exist_ok=True)
    archive_path.parent.mkdir(parents=True, exist_ok=True)

    # Check if a matching downloaded file already exists
    existing = list(target_dir.glob(f"{output_stem.name}.*"))
    for f in existing:
        if f.suffix in [".mp4", ".mkv", ".webm", ".flv"]:
            return {
                "success": True,
                "status": "already_downloaded",
                "error": None,
                "file_path": str(f),
                "file_size": f.stat().st_size,
                "duration_s": None,
            }

    url = url_or_id
    if not url.startswith("http"):
        url = f"https://www.youtube.com/watch?v={url_or_id}"

    # Polite yt-dlp options: 480p cap, prefer mp4/avc1, rate limit, no cookies, sleep
    format_str = (
        f"bv*[height<={height_cap}][vcodec^=avc1]+ba[ext=m4a]/"
        f"b[height<={height_cap}][ext=mp4]/"
        f"bv*[height<={height_cap}]+ba/"
        f"b[height<={height_cap}]/b"
    )

    ydl_opts = {
        "format": format_str,
        "outtmpl": output_template,
        "download_archive": str(archive_path),
        "ratelimit": rate_limit,
        "sleep_interval_requests": sleep_requests,
        "sleep_interval": sleep_interval,
        "max_sleep_interval": sleep_interval + 2.0,
        "quiet": True,
        "no_warnings": True,
        "ignoreerrors": False,
        "no_color": True,
    }

    if ffmpeg_path:
        ydl_opts["ffmpeg_location"] = ffmpeg_path
        ydl_opts["merge_output_format"] = "mp4"

    try:
        with yt_dlp.YoutubeDL(ydl_opts) as ydl:
            info = ydl.extract_info(url, download=True)
            if info is None:
                return {
                    "success": False,
                    "status": "unavailable",
                    "error": "extract_info returned None",
                    "file_path": None,
                    "file_size": 0,
                    "duration_s": None,
                }

            # Find downloaded file
            final_file = None
            for f in target_dir.glob(f"{output_stem.name}.*"):
                if f.suffix in [".mp4", ".mkv", ".webm", ".flv"]:
                    final_file = f
                    break

            size = final_file.stat().st_size if final_file and final_file.exists() else 0
            duration = info.get("duration")

            return {
                "success": bool(final_file and size > 0),
                "status": "downloaded" if final_file and size > 0 else "failed",
                "error": None if final_file and size > 0 else "Downloaded file not found or empty",
                "file_path": str(final_file) if final_file else None,
                "file_size": size,
                "duration_s": float(duration) if duration else None,
            }

    except yt_dlp.utils.DownloadError as e:
        err_msg = str(e)
        status = classify_error(err_msg)
        return {
            "success": False,
            "status": status,
            "error": err_msg,
            "file_path": None,
            "file_size": 0,
            "duration_s": None,
        }
    except Exception as e:
        err_msg = str(e)
        status = classify_error(err_msg)
        return {
            "success": False,
            "status": status,
            "error": err_msg,
            "file_path": None,
            "file_size": 0,
            "duration_s": None,
        }
