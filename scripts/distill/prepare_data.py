#!/usr/bin/env python3
"""Prepare commercial-eligible Open Images V7 and a NC DISC21 validation slice."""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import csv
import hashlib
import heapq
import http.client
import io
from itertools import islice
import json
import os
from pathlib import Path
import re
import tarfile
import time
from typing import Iterable
from urllib.error import HTTPError, URLError
from urllib.parse import urlparse
from urllib.request import Request, urlopen
import zipfile

from PIL import Image, UnidentifiedImageError


GIB = 1024**3
DEFAULT_MAX_TOTAL_BYTES = 15 * GIB
OPENIMAGES_METADATA_URL = (
    "https://storage.googleapis.com/openimages/2016_08/images_2016_08_v5.tar.gz"
)
OPENIMAGES_TRAIN_MEMBER = "images_2016_08/train/images.csv"
DISC21_ARCHIVE_URL = (
    "https://dl.fbaipublicfiles.com/image_similarity_challenge/public/dev_queries.zip"
)
DISC21_ATTRIBUTION_URL = (
    "https://dl.fbaipublicfiles.com/image_similarity_challenge/public/"
    "disc21_testset_yfcc_attributions.csv"
)
DISC21_LICENSE = "https://creativecommons.org/licenses/by-nc/4.0/"
EVAL_SOURCE_TOKENS = ("vcsl", "fivr", "vcdb", "synthetic_v2", "synthetic-v2", "corpus_v2")
ALLOWED_OPENIMAGES_LICENSES = {
    "https://creativecommons.org/licenses/by/2.0/": "CC-BY-2.0",
    "https://creativecommons.org/licenses/by/3.0/": "CC-BY-3.0",
    "https://creativecommons.org/licenses/by/4.0/": "CC-BY-4.0",
    "https://creativecommons.org/publicdomain/zero/1.0/": "CC0-1.0",
    "https://creativecommons.org/publicdomain/mark/1.0/": "PDM-1.0",
}


def set_below_normal_priority() -> str:
    if os.name != "nt":
        return "unchanged-non-windows"
    try:
        import ctypes

        kernel32 = ctypes.windll.kernel32
        kernel32.GetCurrentProcess.restype = ctypes.c_void_p
        kernel32.SetPriorityClass.argtypes = (ctypes.c_void_p, ctypes.c_uint)
        process = kernel32.GetCurrentProcess()
        if not kernel32.SetPriorityClass(process, 0x4000):
            raise OSError("SetPriorityClass failed")
        return "BelowNormal"
    except (AttributeError, OSError):
        return "unable-to-set"


def normalize_license(value: str) -> str:
    parsed = urlparse(value.strip())
    scheme = parsed.scheme.lower()
    if scheme == "http":
        scheme = "https"
    return f"{scheme}://{parsed.netloc.lower()}{parsed.path}".rstrip("/") + "/"


def openimages_license(value: str) -> str | None:
    return ALLOWED_OPENIMAGES_LICENSES.get(normalize_license(value))


def assert_not_eval_source(*values: object) -> None:
    joined = "\n".join(str(value or "").lower() for value in values)
    found = [
        token
        for token in EVAL_SOURCE_TOKENS
        if re.search(
            rf"(?:^|[/\\_.\s-]){re.escape(token)}(?:$|[/\\_.\s-])",
            joined,
        )
    ]
    if found:
        raise ValueError(f"evaluation source token present in candidate: {found}")


def assert_manifest_is_commercially_safe(row: dict) -> None:
    assert_not_eval_source(
        row.get("source"),
        row.get("source_id"),
        row.get("path"),
        row.get("original_url"),
        row.get("attribution_url"),
    )
    if row["source"] == "openimages-v7":
        if row.get("commercial_use_allowed") is not True:
            raise ValueError("Open Images row is not marked commercial-use-allowed")
        if openimages_license(row.get("license_url", "")) is None:
            raise ValueError(f"Open Images row has disallowed license: {row['license_url']}")
    elif row["source"] in {"wikimedia-commons", "internet-archive"}:
        if row.get("commercial_use_allowed") is not True:
            raise ValueError("licensed video row is not marked commercial-use-allowed")
        if not row.get("author") or not row.get("attribution_url"):
            raise ValueError("licensed video row is missing creator attribution")
        license_url = normalize_license(row.get("license_url", ""))
        if not (
            "creativecommons.org/publicdomain/" in license_url
            or "creativecommons.org/licenses/by/" in license_url
        ):
            raise ValueError(f"video row has disallowed license: {row['license_url']}")


def http_size(url: str) -> int | None:
    request = Request(url, method="HEAD", headers={"User-Agent": "dupesift-distill/1"})
    try:
        with urlopen(request, timeout=45) as response:
            value = response.headers.get("Content-Length")
            return int(value) if value else None
    except (HTTPError, URLError, TimeoutError):
        return None


def download_file(
    url: str,
    destination: Path,
    *,
    max_total_bytes: int | None = None,
    known_total_bytes: int = 0,
) -> int:
    destination.parent.mkdir(parents=True, exist_ok=True)
    temporary = destination.with_suffix(destination.suffix + ".part")
    offset = temporary.stat().st_size if temporary.exists() else 0
    remote_size = http_size(url)
    if destination.exists():
        if remote_size is None or destination.stat().st_size == remote_size:
            return destination.stat().st_size
    if remote_size is not None and offset > remote_size:
        temporary.unlink()
        offset = 0
    if max_total_bytes is not None and remote_size is not None:
        if known_total_bytes + remote_size - offset > max_total_bytes:
            raise RuntimeError(
                f"download would exceed {max_total_bytes} bytes: "
                f"{known_total_bytes + remote_size - offset}"
            )
    request = Request(
        url,
        headers={
            "User-Agent": "dupesift-distill/1",
            **({"Range": f"bytes={offset}-"} if offset else {}),
        },
    )
    try:
        with urlopen(request, timeout=120) as response:
            if offset and response.status == 206:
                mode = "ab"
            else:
                mode = "wb"
                offset = 0
            with temporary.open(mode) as output:
                while block := response.read(4 * 1024 * 1024):
                    output.write(block)
    except (HTTPError, URLError, TimeoutError, http.client.IncompleteRead) as error:
        raise RuntimeError(f"failed downloading {url}: {error}") from error
    downloaded = temporary.stat().st_size
    if remote_size is not None and downloaded != remote_size:
        raise RuntimeError(
            f"incomplete download for {url}: expected {remote_size}, got {downloaded}"
        )
    os.replace(temporary, destination)
    return downloaded


def select_openimages_candidates(
    metadata_archive: Path,
    count: int,
    *,
    seed: int = 20261124,
    oversample: float = 1.5,
) -> list[dict]:
    wanted = max(count, int(count * oversample))
    heap: list[tuple[int, str, dict]] = []
    allowed_seen = 0
    rejected_license: dict[str, int] = {}
    with tarfile.open(metadata_archive, "r:gz") as archive:
        member = archive.getmember(OPENIMAGES_TRAIN_MEMBER)
        stream = archive.extractfile(member)
        if stream is None:
            raise RuntimeError(f"cannot extract {OPENIMAGES_TRAIN_MEMBER}")
        text = io.TextIOWrapper(stream, encoding="utf-8")
        for row in csv.DictReader(text):
            license_name = openimages_license(row.get("License", ""))
            if license_name is None:
                key = row.get("License", "(missing)")
                rejected_license[key] = rejected_license.get(key, 0) + 1
                continue
            assert_not_eval_source(
                row.get("ImageID"),
                row.get("OriginalURL"),
                row.get("OriginalLandingURL"),
                row.get("Author"),
                row.get("Title"),
            )
            allowed_seen += 1
            rank = int.from_bytes(
                hashlib.blake2b(
                    f"{seed}:{row['ImageID']}".encode(), digest_size=8
                ).digest(),
                "little",
            )
            item = (-rank, row["ImageID"], row)
            if len(heap) < wanted:
                heapq.heappush(heap, item)
            elif rank < -heap[0][0]:
                heapq.heapreplace(heap, item)
    if len(heap) < count:
        raise RuntimeError(f"only {len(heap)} Open Images candidates satisfy the license filter")
    selected = [
        row
        for _, _, row in sorted(
            heap, key=lambda item: (-item[0], item[1])
        )
    ]
    summary_path = metadata_archive.parent / "openimages-selection-summary.json"
    summary_path.write_text(
        json.dumps(
            {
                "seed": seed,
                "allowed_seen": allowed_seen,
                "candidates": len(selected),
                "rejected_license_counts": rejected_license,
                "allowed_license_url_values": sorted(ALLOWED_OPENIMAGES_LICENSES),
            },
            indent=2,
        ),
        encoding="utf-8",
    )
    return selected


def openimages_manifest_row(
    row: dict,
    output_dir: Path,
    images_dir: Path,
) -> dict:
    license_url = normalize_license(row["License"])
    manifest_row = {
        "id": f"openimages-{row['ImageID']}",
        "path": str((images_dir / f"{row['ImageID']}.jpg").relative_to(output_dir)),
        "source": "openimages-v7",
        "source_id": row["ImageID"],
        "split": "train",
        "shot": f"openimages-{row['ImageID']}",
        "time_sec": 0,
        "license": openimages_license(license_url),
        "license_url": license_url,
        "commercial_use_allowed": True,
        "training_inclusion": True,
        "release_eligible": True,
        "author": row.get("Author", ""),
        "title": row.get("Title", ""),
        "attribution_url": row.get("OriginalLandingURL", ""),
        "author_url": row.get("AuthorProfileURL", ""),
        "original_url": row.get("OriginalURL", ""),
        "thumbnail_url": row.get("Thumbnail300KURL", ""),
        "original_size": int(row.get("OriginalSize") or 0),
        "original_md5_base64": row.get("OriginalMD5", ""),
    }
    assert_manifest_is_commercially_safe(manifest_row)
    return manifest_row


def manifest_for_existing_openimages(
    metadata_archive: Path,
    output_dir: Path,
    count: int,
) -> tuple[list[dict], int]:
    images_dir = output_dir / "openimages-v7"
    files = sorted(
        path
        for path in images_dir.glob("*.jpg")
        if path.stat().st_size >= 1024
    )[:count]
    wanted = {path.stem for path in files}
    if len(wanted) < count:
        raise RuntimeError(f"only {len(wanted)} existing Open Images files")
    rows: list[dict] = []
    with tarfile.open(metadata_archive, "r:gz") as archive:
        member = archive.getmember(OPENIMAGES_TRAIN_MEMBER)
        stream = archive.extractfile(member)
        if stream is None:
            raise RuntimeError(f"cannot extract {OPENIMAGES_TRAIN_MEMBER}")
        for metadata in csv.DictReader(io.TextIOWrapper(stream, encoding="utf-8")):
            if metadata["ImageID"] not in wanted:
                continue
            rows.append(openimages_manifest_row(metadata, output_dir, images_dir))
            if len(rows) == count:
                break
    if len(rows) != count:
        raise RuntimeError(
            f"metadata join found {len(rows)} of {count} existing Open Images files"
        )
    rows.sort(key=lambda row: row["source_id"])
    selected_ids = {row["source_id"] for row in rows}
    for path in images_dir.glob("*.jpg"):
        if path.stem not in selected_ids:
            path.unlink()
    return rows, sum(path.stat().st_size for path in files if path.stem in selected_ids)


def estimate_thumbnail_bytes(candidates: list[dict], samples: int = 64) -> dict:
    values = []
    for row in candidates:
        if len(values) >= samples:
            break
        url = row.get("Thumbnail300KURL")
        if not url:
            continue
        try:
            request = Request(url, headers={"User-Agent": "dupesift-distill/1"})
            with urlopen(request, timeout=45) as response:
                size = sum(
                    len(block)
                    for block in iter(lambda: response.read(256 * 1024), b"")
                )
            if size:
                values.append(size)
        except (HTTPError, URLError, TimeoutError):
            continue
    if not values:
        raise RuntimeError("could not estimate any Open Images thumbnail sizes")
    average = sum(values) / len(values)
    return {
        "samples": len(values),
        "average_bytes": average,
        "estimated_50000_bytes": round(average * 50_000),
        "observed_min_bytes": min(values),
        "observed_max_bytes": max(values),
    }


def save_image_bytes(payload: bytes, destination: Path, max_edge: int) -> int:
    try:
        with Image.open(io.BytesIO(payload)) as source:
            image = source.convert("RGB")
            if max(image.size) > max_edge:
                image.thumbnail((max_edge, max_edge), Image.Resampling.LANCZOS)
            temporary = destination.with_suffix(".tmp.jpg")
            image.save(temporary, "JPEG", quality=88, optimize=True)
    except (OSError, UnidentifiedImageError) as error:
        raise RuntimeError(f"invalid image payload: {error}") from error
    os.replace(temporary, destination)
    return destination.stat().st_size


def download_openimages_one(row: dict, images_dir: Path, max_edge: int) -> tuple[dict, int]:
    destination = images_dir / f"{row['ImageID']}.jpg"
    if destination.is_file() and destination.stat().st_size >= 1024:
        return row, destination.stat().st_size
    if destination.exists():
        destination.unlink()
    last_error: Exception | None = None
    url = row.get("Thumbnail300KURL")
    if not url:
        raise RuntimeError(f"{row['ImageID']}: thumbnail URL missing")
    for attempt in range(3):
        try:
            request = Request(url, headers={"User-Agent": "dupesift-distill/1"})
            with urlopen(request, timeout=120) as response:
                payload = response.read()
            return row, save_image_bytes(payload, destination, max_edge)
        except (HTTPError, URLError, TimeoutError, RuntimeError) as error:
            last_error = error
            time.sleep(1.0 * (attempt + 1))
    raise RuntimeError(f"{row['ImageID']}: {last_error}")


def prepare_openimages(
    candidates: list[dict],
    output_dir: Path,
    *,
    count: int,
    workers: int,
    max_edge: int,
) -> tuple[list[dict], int]:
    images_dir = output_dir / "openimages-v7"
    images_dir.mkdir(parents=True, exist_ok=True)
    successful: list[dict] = []
    total_bytes = 0
    candidates_iter = iter(candidates)
    with ThreadPoolExecutor(max_workers=workers) as pool:
        futures = {
            pool.submit(download_openimages_one, row, images_dir, max_edge): row
            for row in islice(candidates_iter, workers * 2)
        }
        while futures and len(successful) < count:
            done = next(as_completed(futures))
            try:
                row, size = done.result()
            except RuntimeError:
                row = futures.pop(done)
            else:
                futures.pop(done)
                total_bytes += size
                successful.append(openimages_manifest_row(row, output_dir, images_dir))
            if len(successful) < count:
                next_row = next(candidates_iter, None)
                if next_row is not None:
                    future = pool.submit(
                        download_openimages_one, next_row, images_dir, max_edge
                    )
                    futures[future] = next_row
        for future in futures:
            future.cancel()
    if len(successful) < count:
        raise RuntimeError(
            f"only {len(successful)} of {count} Open Images downloads succeeded"
        )
    successful.sort(key=lambda row: row["source_id"])
    selected_ids = {row["source_id"] for row in successful}
    for path in images_dir.glob("*.jpg"):
        if path.stem not in selected_ids:
            path.unlink()
    return successful, total_bytes


def read_disc21_attributions(path: Path) -> dict[str, dict]:
    with path.open(encoding="utf-8-sig", newline="") as stream:
        reader = csv.DictReader(stream)
        rows = {}
        for row in reader:
            image_id = (
                row.get("ImageID")
                or row.get("image_id")
                or row.get("disc21_id")
                or row.get("flickr_id")
                or ""
            ).strip()
            if image_id:
                rows[image_id] = row
        return rows


def prepare_disc21_validation(
    archive: Path,
    attribution_path: Path,
    output_dir: Path,
    count: int,
) -> tuple[list[dict], int]:
    images_dir = output_dir / "disc21-validation"
    images_dir.mkdir(parents=True, exist_ok=True)
    attributions = read_disc21_attributions(attribution_path)
    selected: list[dict] = []
    total_bytes = 0
    with zipfile.ZipFile(archive) as images:
        members = sorted(
            (
                member
                for member in images.infolist()
                if not member.is_dir()
                and member.filename.lower().endswith((".jpg", ".jpeg", ".png"))
            ),
            key=lambda member: member.filename,
        )
        for member in members:
            if len(selected) >= count:
                break
            source_id = Path(member.filename).stem
            assert_not_eval_source(source_id, member.filename)
            destination = images_dir / f"{source_id}.jpg"
            payload = images.read(member)
            try:
                saved = save_image_bytes(payload, destination, 640)
            except RuntimeError:
                continue
            total_bytes += saved
            attribution = attributions.get(source_id, {})
            attribution_url = (
                attribution.get("OriginalLandingURL")
                or attribution.get("photo_url")
                or attribution.get("url")
                or "https://sites.google.com/view/isc2021/dataset"
            )
            row = {
                "id": f"disc21-{source_id}",
                "path": str(destination.relative_to(output_dir)),
                "source": "disc21",
                "source_id": source_id,
                "split": "validation",
                "shot": f"disc21-{source_id}",
                "time_sec": 0,
                "license": "CC-BY-NC-4.0",
                "license_url": DISC21_LICENSE,
                "commercial_use_allowed": False,
                "training_inclusion": False,
                "release_eligible": False,
                "author": (
                    attribution.get("Author")
                    or attribution.get("author")
                    or attribution.get("flickr_user")
                    or ""
                ),
                "attribution_url": attribution_url,
                "archive": archive.name,
                "archive_member": member.filename,
            }
            assert_not_eval_source(
                row["source_id"], row["path"], row["archive_member"], row["attribution_url"]
            )
            selected.append(row)
    if len(selected) != count:
        raise RuntimeError(f"only extracted {len(selected)} of {count} DISC21 images")
    return selected, total_bytes


def write_jsonl(path: Path, rows: Iterable[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    with temporary.open("w", encoding="utf-8") as stream:
        for row in rows:
            stream.write(json.dumps(row, ensure_ascii=False) + "\n")
    os.replace(temporary, path)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-root", type=Path, default=Path(r"D:\dupesift-distill\data"))
    parser.add_argument("--openimages-count", type=int, default=50_000)
    parser.add_argument("--disc21-count", type=int, default=5_000)
    parser.add_argument(
        "--max-total-gib", type=float, default=DEFAULT_MAX_TOTAL_BYTES / GIB
    )
    parser.add_argument("--download-workers", type=int, default=8)
    parser.add_argument("--max-edge", type=int, default=640)
    parser.add_argument("--seed", type=int, default=20261124)
    parser.add_argument(
        "--video-manifest",
        type=Path,
        help="Audited noref video frames to append to pilot-training.jsonl",
    )
    parser.add_argument("--plan-only", action="store_true")
    parser.add_argument(
        "--allow-disc21-training",
        action="store_true",
        help="Research-only: mark NC DISC21 rows training_inclusion=true. Never release it.",
    )
    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    if args.openimages_count < 1 or args.disc21_count < 0 or args.disc21_count > 5_000:
        parser.error("Open Images count must be positive and DISC21 count must be 0..5000")
    if args.download_workers < 1:
        parser.error("--download-workers must be positive")
    if args.max_total_gib <= 0:
        parser.error("--max-total-gib must be positive")
    max_bytes = int(args.max_total_gib * GIB)
    priority = set_below_normal_priority()
    data_root = args.data_root.resolve()
    download_dir = data_root.parent / "download"
    data_root.mkdir(parents=True, exist_ok=True)
    download_dir.mkdir(parents=True, exist_ok=True)
    metadata_archive = download_dir / "images_2016_08_v5.tar.gz"
    disc_archive = download_dir / "disc21-dev_queries.zip"
    disc_attributions = download_dir / "disc21_testset_yfcc_attributions.csv"

    total_downloaded = download_file(
        OPENIMAGES_METADATA_URL, metadata_archive, max_total_bytes=max_bytes
    )
    images_dir = data_root / "openimages-v7"
    existing_images = (
        sum(1 for path in images_dir.glob("*.jpg") if path.stat().st_size >= 1024)
        if images_dir.exists()
        else 0
    )
    plan_path = data_root / "pilot-download-plan.json"
    if existing_images >= args.openimages_count and plan_path.exists():
        previous_plan = json.loads(plan_path.read_text(encoding="utf-8"))
        estimate = previous_plan["openimages_thumbnail_estimate"]
        candidates = []
    else:
        candidates = select_openimages_candidates(
            metadata_archive, args.openimages_count, seed=args.seed
        )
        estimate = estimate_thumbnail_bytes(candidates)
    disc_size = http_size(DISC21_ARCHIVE_URL) if args.disc21_count else 0
    disc_attribution_size = (
        http_size(DISC21_ATTRIBUTION_URL) if args.disc21_count else 0
    )
    if args.disc21_count and (disc_size is None or disc_attribution_size is None):
        raise RuntimeError("could not determine DISC21 transfer size")
    disc_total_size = disc_size + disc_attribution_size
    openimages_estimate = round(estimate["average_bytes"] * args.openimages_count)
    planned = total_downloaded + openimages_estimate + disc_total_size
    plan = {
        "priority": priority,
        "max_total_bytes": max_bytes,
        "metadata_bytes": total_downloaded,
        "openimages_estimate_bytes": openimages_estimate,
        "disc21_archive_bytes": disc_size,
        "disc21_attribution_bytes": disc_attribution_size,
        "planned_transferred_bytes": planned,
        "fits_budget": planned <= max_bytes,
        "openimages_thumbnail_estimate": estimate,
        "commands": {
            "prepare": (
                f"python scripts\\distill\\prepare_data.py --data-root {data_root} "
                f"--openimages-count {args.openimages_count} "
                f"--disc21-count {args.disc21_count} --max-total-gib {args.max_total_gib:g}"
            ),
            "teacher_cache": (
                "python scripts\\distill\\cache_teacher.py "
                f"--manifest {data_root / 'pilot-training.jsonl'} "
                f"--cache-dir {data_root.parent / 'cache' / 'sscd-disc-mixup'} "
                "--teacher-model vendor\\models\\files\\sscd_disc_mixup.onnx "
                "--device directml --batch-size 4 --shard-size 4096"
            ),
            "pilot_training": (
                "python scripts\\distill\\train.py "
                f"--manifest {data_root / 'pilot-training.jsonl'} "
                f"--cache-dir {data_root.parent / 'cache' / 'sscd-disc-mixup'} "
                f"--output-dir {data_root.parent / 'runs' / 'pilot-small-224'} "
                "--preset pilot --max-images 50000 --backbone small "
                "--input-size 224 --device directml --batch-size 4 "
                "--num-workers 2 --epochs 5 --seed 20261124"
            ),
            "disc21_validation_cache": (
                "python scripts\\distill\\cache_teacher.py "
                f"--manifest {data_root / 'pilot-validation-disc21.jsonl'} "
                f"--cache-dir {data_root.parent / 'cache' / 'sscd-disc21-validation'} "
                "--teacher-model vendor\\models\\files\\sscd_disc_mixup.onnx "
                "--device directml --batch-size 4 --shard-size 4096"
            ),
        },
    }
    plan_path.write_text(json.dumps(plan, indent=2), encoding="utf-8")
    print(json.dumps({"event": "download-plan", **plan}, indent=2), flush=True)
    if not plan["fits_budget"]:
        raise RuntimeError(
            f"estimated transfer {planned} exceeds {max_bytes}; obtain approval "
            "before raising --max-total-gib"
        )
    if args.plan_only:
        return 0

    if existing_images >= args.openimages_count:
        openimages_rows, openimages_bytes = manifest_for_existing_openimages(
            metadata_archive, data_root, args.openimages_count
        )
    else:
        openimages_rows, openimages_bytes = prepare_openimages(
            candidates,
            data_root,
            count=args.openimages_count,
            workers=args.download_workers,
            max_edge=args.max_edge,
        )
    if openimages_bytes + disc_total_size > max_bytes:
        raise RuntimeError(
            "Open Images final bytes plus DISC21 archive exceed the transfer/storage budget"
        )

    disc_rows: list[dict] = []
    if args.disc21_count:
        download_file(
            DISC21_ATTRIBUTION_URL,
            disc_attributions,
            max_total_bytes=max_bytes,
            known_total_bytes=openimages_bytes,
        )
        download_file(
            DISC21_ARCHIVE_URL,
            disc_archive,
            max_total_bytes=max_bytes,
            known_total_bytes=openimages_bytes + disc_attributions.stat().st_size,
        )
        disc_rows, disc_bytes = prepare_disc21_validation(
            disc_archive,
            disc_attributions,
            data_root,
            args.disc21_count,
        )
        if args.allow_disc21_training:
            for row in disc_rows:
                row["training_inclusion"] = True
        disc_archive.unlink(missing_ok=True)
    else:
        disc_bytes = 0
    metadata_archive.unlink(missing_ok=True)
    video_rows = []
    if args.video_manifest:
        for line in args.video_manifest.read_text(encoding="utf-8").splitlines():
            if line.strip():
                row = json.loads(line)
                assert_manifest_is_commercially_safe(row)
                if row.get("training_inclusion") is not True:
                    raise ValueError("video manifest row is not training_inclusion=true")
                video_rows.append(row)
    rows = openimages_rows + video_rows + disc_rows
    write_jsonl(data_root / "pilot.jsonl", rows)
    write_jsonl(
        data_root / "pilot-training.jsonl",
        [row for row in rows if row.get("training_inclusion") is True],
    )
    write_jsonl(
        data_root / "pilot-validation-disc21.jsonl",
        [row for row in rows if row.get("source") == "disc21"],
    )
    for row in rows:
        assert_manifest_is_commercially_safe(row)
    report = {
        **plan,
        "priority": priority,
        "openimages_count": len(openimages_rows),
        "openimages_final_bytes": openimages_bytes,
        "video_count": len(video_rows),
        "video_final_bytes": sum(
            (args.video_manifest.parent / row["path"]).stat().st_size
            for row in video_rows
        )
        if args.video_manifest
        else 0,
        "disc21_count": len(disc_rows),
        "disc21_final_bytes": disc_bytes,
        "disc21_training_inclusion": args.allow_disc21_training,
        "final_data_bytes": sum(
            path.stat().st_size
            for path in data_root.rglob("*")
            if path.is_file() and path.suffix.lower() in (".jpg", ".jpeg", ".png")
        ),
        "manifest": str(data_root / "pilot.jsonl"),
        "training_manifest": str(data_root / "pilot-training.jsonl"),
        "validation_manifest": str(data_root / "pilot-validation-disc21.jsonl"),
    }
    (data_root / "pilot-download-report.json").write_text(
        json.dumps(report, indent=2), encoding="utf-8"
    )
    print(json.dumps({"event": "complete", **report}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
