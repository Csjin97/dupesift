#!/usr/bin/env python3
"""Rebuild the distillation data tree on another PC from its manifests.

The manifests (pilot-training.jsonl, pilot-validation-disc21.jsonl and
video-candidates.jsonl) record every file's source URL and checksum. This
script downloads the files from those original sources instead of copying the
13 GB data folder:
- Open Images thumbnails
- the DISC21 dev-query archive, for the validation rows only
- the Commons videos, which it then re-decodes at the same 1 fps

Bytes can differ from the original PC (JPEG re-encode, FFmpeg build), so the
teacher cache is rebuilt there from these files.

Rows whose source is gone are dropped. The manifest is rewritten to the files
that exist, and the original is kept as *.orig.jsonl. Reruns skip finished
files.
"""

from __future__ import annotations

import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
from pathlib import Path
import shutil
import sys
import time
from urllib.request import Request, urlopen
import zipfile

from common import read_jsonl
from prepare_data import (
    DISC21_ARCHIVE_URL,
    download_file as download_plain,
    save_image_bytes,
    set_below_normal_priority,
)
from prepare_video_data import Candidate, dct_basis, decode_noref
from prepare_video_data import download_file as download_video


def write_rows(path: Path, rows: list[dict]) -> None:
    temporary = path.with_suffix(".jsonl.tmp")
    with temporary.open("w", encoding="utf-8", newline="\n") as output:
        for row in rows:
            output.write(json.dumps(row, ensure_ascii=False) + "\n")
    os.replace(temporary, path)


def local_path(data_root: Path, row: dict) -> Path:
    return data_root / Path(row["path"].replace("\\", "/"))


def fetch_openimage(row: dict, data_root: Path, max_edge: int) -> tuple[dict, str | None]:
    destination = local_path(data_root, row)
    if destination.is_file() and destination.stat().st_size >= 1024:
        return row, None
    destination.parent.mkdir(parents=True, exist_ok=True)
    error = "no thumbnail_url"
    for attempt in range(3):
        url = row.get("thumbnail_url") or row.get("original_url")
        if not url:
            break
        try:
            request = Request(url, headers={"User-Agent": "dupesift-distill/1"})
            with urlopen(request, timeout=120) as response:
                payload = response.read()
            save_image_bytes(payload, destination, max_edge)
            return row, None
        except Exception as caught:  # noqa: BLE001 - one dead link must not stop the run
            error = str(caught)
            time.sleep(1.0 * (attempt + 1))
    return row, error


def fetch_openimages(rows: list[dict], data_root: Path, workers: int, max_edge: int) -> set[str]:
    failed: set[str] = set()
    done = 0
    with ThreadPoolExecutor(max_workers=workers) as pool:
        futures = [pool.submit(fetch_openimage, row, data_root, max_edge) for row in rows]
        for future in as_completed(futures):
            row, error = future.result()
            done += 1
            if error:
                failed.add(row["id"])
            if done % 2000 == 0 or done == len(rows):
                print(json.dumps({"event": "openimages", "done": done, "total": len(rows),
                                  "failed": len(failed)}), flush=True)
    return failed


def fetch_disc21(rows: list[dict], data_root: Path, download_root: Path) -> set[str]:
    pending = [row for row in rows if not local_path(data_root, row).is_file()]
    if not pending:
        return set()
    archive = download_root / "disc21-dev_queries.zip"
    print(json.dumps({"event": "disc21-download", "rows": len(pending)}), flush=True)
    download_plain(DISC21_ARCHIVE_URL, archive)
    failed: set[str] = set()
    with zipfile.ZipFile(archive) as images:
        names = set(images.namelist())
        for row in pending:
            member = row["archive_member"]
            if member not in names:
                failed.add(row["id"])
                continue
            destination = local_path(data_root, row)
            destination.parent.mkdir(parents=True, exist_ok=True)
            save_image_bytes(images.read(member), destination, 640)
    return failed


def fetch_videos(
    rows: list[dict],
    candidates: dict[str, Candidate],
    data_root: Path,
    download_root: Path,
    repo: Path,
    ffmpeg: Path,
    ffprobe: Path,
    mib_per_second: float,
) -> set[str]:
    by_video: dict[str, list[dict]] = defaultdict(list)
    for row in rows:
        by_video[row["video_id"]].append(row)
    basis = dct_basis(repo)
    failed: set[str] = set()
    for index, (video_id, frames) in enumerate(sorted(by_video.items()), start=1):
        missing = [row for row in frames if not local_path(data_root, row).is_file()]
        if not missing:
            continue
        candidate = candidates.get(video_id)
        progress = {"event": "video", "index": index, "videos": len(by_video), "id": video_id,
                    "frames": len(missing)}
        if candidate is None:
            failed.update(row["id"] for row in frames)
            print(json.dumps({**progress, "error": "not in video-candidates.jsonl"}), flush=True)
            continue
        video = download_root / "video" / f"{candidate.safe_id}{Path(candidate.filename).suffix}"
        scratch = download_root / "decode" / candidate.safe_id
        try:
            download_video(candidate, video, mib_per_second)
            if scratch.exists():
                shutil.rmtree(scratch)
            decode_noref(ffmpeg, ffprobe, video, scratch / "frames", scratch / "tmp", basis)
            for row in missing:
                source = scratch / "frames" / Path(row["path"].replace("\\", "/")).name
                if not source.is_file():
                    failed.add(row["id"])
                    continue
                destination = local_path(data_root, row)
                destination.parent.mkdir(parents=True, exist_ok=True)
                os.replace(source, destination)
            print(json.dumps(progress), flush=True)
        except Exception as caught:  # noqa: BLE001 - keep going with the other videos
            failed.update(row["id"] for row in missing)
            print(json.dumps({**progress, "error": str(caught)}), flush=True)
        finally:
            shutil.rmtree(scratch, ignore_errors=True)
            if video.exists():
                video.unlink()
    return failed


def finalize(manifest: Path, rows: list[dict], data_root: Path) -> dict:
    original = manifest.with_suffix(".orig.jsonl")
    if not original.exists():
        shutil.copyfile(manifest, original)
    kept = [row for row in rows if local_path(data_root, row).is_file()]
    write_rows(manifest, kept)
    return {"manifest": str(manifest), "rows": len(rows), "kept": len(kept),
            "dropped": len(rows) - len(kept)}


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data-root", type=Path, default=Path(r"D:\dupesift-distill\data"))
    parser.add_argument("--download-root", type=Path,
                        default=Path(r"D:\dupesift-distill\download\refetch"))
    parser.add_argument("--repo", type=Path, default=root)
    parser.add_argument("--ffmpeg-dir", type=Path, default=root / "vendor/ffmpeg/windows-x86_64")
    parser.add_argument("--workers", type=int, default=16)
    parser.add_argument("--max-edge", type=int, default=640)
    parser.add_argument("--download-mib-s", type=float, default=6.0)
    parser.add_argument("--only", choices=("openimages", "disc21", "video", "all"), default="all")
    args = parser.parse_args()

    for path in (args.data_root, args.download_root):
        if os.name == "nt" and path.resolve().drive.upper() == "C:":
            raise SystemExit(f"keep data off C: ({path})")
    print(json.dumps({"event": "start", "priority": set_below_normal_priority()}), flush=True)
    args.download_root.mkdir(parents=True, exist_ok=True)

    train_manifest = args.data_root / "pilot-training.jsonl"
    valid_manifest = args.data_root / "pilot-validation-disc21.jsonl"
    train_source = train_manifest.with_suffix(".orig.jsonl")
    valid_source = valid_manifest.with_suffix(".orig.jsonl")
    train_rows = read_jsonl(train_source if train_source.exists() else train_manifest)
    valid_rows = read_jsonl(valid_source if valid_source.exists() else valid_manifest)

    failed: set[str] = set()
    if args.only in ("openimages", "all"):
        images = [row for row in train_rows if row["source"] == "openimages-v7"]
        failed |= fetch_openimages(images, args.data_root, args.workers, args.max_edge)
    if args.only in ("disc21", "all"):
        failed |= fetch_disc21(valid_rows, args.data_root, args.download_root)
    if args.only in ("video", "all"):
        candidates = {
            row["source_id"]: Candidate(**{key: row[key] for key in Candidate.__dataclass_fields__})
            for row in read_jsonl(args.data_root / "video-candidates.jsonl")
        }
        frames = [row for row in train_rows if row.get("video_id")]
        ffmpeg = args.ffmpeg_dir / ("ffmpeg.exe" if os.name == "nt" else "ffmpeg")
        ffprobe = args.ffmpeg_dir / ("ffprobe.exe" if os.name == "nt" else "ffprobe")
        if not ffmpeg.is_file() or not ffprobe.is_file():
            raise SystemExit(f"FFmpeg not found under {args.ffmpeg_dir}; run scripts\\fetch-ffmpeg.ps1")
        failed |= fetch_videos(frames, candidates, args.data_root, args.download_root, args.repo,
                               ffmpeg, ffprobe, args.download_mib_s)

    summary: dict = {"event": "done", "only": args.only, "failed_rows": len(failed)}
    if args.only == "all":
        # Rewrite the manifests only after every source ran; a partial run would
        # drop the rows of the sources it skipped.
        summary["train"] = finalize(train_manifest, train_rows, args.data_root)
        summary["validation"] = finalize(valid_manifest, valid_rows, args.data_root)
    (args.data_root / "refetch-report.json").write_text(json.dumps(summary, indent=2),
                                                        encoding="utf-8")
    print(json.dumps(summary, indent=2), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
