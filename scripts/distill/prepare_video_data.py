#!/usr/bin/env python3
"""Build an audited CC0/PD/CC-BY noref video-frame training manifest on D:."""

from __future__ import annotations

import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass
import hashlib
import html
from http.client import IncompleteRead
import json
import os
from pathlib import Path
import random
import re
import shutil
import sqlite3
import ssl
import struct
import subprocess
import time
from typing import Iterable
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode, urlsplit
from urllib.request import HTTPSHandler, Request, build_opener

import certifi

import numpy as np
from PIL import Image


GIB = 1024**3
MIB = 1024**2
COMMONS_API = "https://commons.wikimedia.org/w/api.php"
IA_SEARCH = "https://archive.org/advancedsearch.php"
IA_METADATA = "https://archive.org/metadata"
USER_AGENT = "dupesift-distill-video/1 (audited licensed training corpus)"
HTTPS_OPENER = build_opener(
    HTTPSHandler(context=ssl.create_default_context(cafile=certifi.where()))
)
ALLOWED_LICENSES = (
    "publicdomain/zero",
    "publicdomain/mark",
    "/licenses/by/",
)
EVAL_TOKENS = (
    "vcsl",
    "fivr",
    "vcdb",
    "synthetic_v2",
    "synthetic-v2",
    "corpus_v2",
    # Talk channels of the hard-negative eval corpora (scripts/fetch-eval-sources.ps1):
    # training must hold out these channels, not only their exact files.
    "green interview",
    "green_interview",
    "internet hall of fame",
    "internet_hall_of_fame",
    "imaginingtheinternet",
)
# Fixed-camera, same-speaker footage for same-background hard negatives (QAT plan B1).
TALK_QUERIES = (
    "filetype:video interview",
    "filetype:video lecture",
    "filetype:video talk speaker",
    "filetype:video conference presentation",
    "filetype:video press conference",
    "filetype:video panel discussion",
    "filetype:video speech",
    "filetype:video news studio",
    "filetype:video podcast",
    "filetype:video seminar",
)
IA_TALK_SUBJECTS = ("interview", "lecture", "talk", "speech", "conference", "seminar", "panel")
BLENDER_TOKENS = (
    "big buck bunny",
    "big_buck_bunny",
    "bigbuckbunny",
    "caminandes",
    "elephant dream",
    "elephant's dream",
    "ed 1024",
    "ed_1024",
    "tears of steel",
    "tears_of_steel",
)


def set_below_normal_priority() -> str:
    if os.name != "nt":
        return "unchanged-non-windows"
    try:
        import ctypes

        kernel32 = ctypes.windll.kernel32
        kernel32.GetCurrentProcess.restype = ctypes.c_void_p
        kernel32.SetPriorityClass.argtypes = (ctypes.c_void_p, ctypes.c_uint)
        if not kernel32.SetPriorityClass(kernel32.GetCurrentProcess(), 0x00004000):
            raise OSError("SetPriorityClass failed")
        return "BelowNormal"
    except (AttributeError, OSError):
        return "unable-to-set"


def strip_html(value: object) -> str:
    return html.unescape(re.sub(r"<[^>]+>", " ", str(value or ""))).strip()


def request_json(url: str, params: dict[str, object] | None = None) -> dict:
    if params is not None:
        url += ("&" if "?" in url else "?") + urlencode(params, doseq=True)
    request = Request(url, headers={"User-Agent": USER_AGENT})
    for attempt in range(6):
        try:
            with HTTPS_OPENER.open(request, timeout=120) as response:
                time.sleep(0.5)
                return json.load(response)
        except HTTPError as error:
            if error.code != 429 or attempt == 5:
                raise
            time.sleep(min(120, 5 * (2**attempt)))
    raise AssertionError("unreachable request retry state")


def license_name(url: str, short_name: str = "") -> str | None:
    value = (url or "").lower()
    if "creativecommons.org/publicdomain/zero/" in value:
        return "CC0-1.0"
    if "creativecommons.org/publicdomain/mark/" in value or "publicdomain/" in value:
        return "PDM-1.0"
    match = re.search(r"creativecommons\.org/licenses/by/([^/]+)/", value)
    if match:
        return f"CC-BY-{match.group(1)}"
    lowered_short = short_name.lower()
    if lowered_short in {"cc0", "public domain"}:
        return "CC0-1.0" if lowered_short == "cc0" else "PDM-1.0"
    return None


def canonical_license_url(name: str) -> str:
    if name == "CC0-1.0":
        return "https://creativecommons.org/publicdomain/zero/1.0/"
    if name == "PDM-1.0":
        return "https://creativecommons.org/publicdomain/mark/1.0/"
    if name.startswith("CC-BY-"):
        return f"https://creativecommons.org/licenses/by/{name.removeprefix('CC-BY-')}/"
    raise ValueError(f"cannot canonicalize license: {name}")


def reject_reason(*values: object) -> str | None:
    joined = "\n".join(strip_html(value).lower() for value in values)
    eval_tokens = [token for token in EVAL_TOKENS if token in joined]
    if eval_tokens:
        return f"eval-token:{','.join(eval_tokens)}"
    blender = [token for token in BLENDER_TOKENS if token in joined]
    if blender:
        return f"blender-eval:{','.join(blender)}"
    return None


@dataclass
class Candidate:
    source: str
    source_id: str
    title: str
    video_url: str
    landing_url: str
    author: str
    license: str
    license_url: str
    bytes: int
    duration_sec: float
    checksum: str
    width: int
    height: int
    filename: str

    @property
    def safe_id(self) -> str:
        return re.sub(r"[^A-Za-z0-9._-]+", "_", self.source_id)[:180]


def commons_candidates(
    *, target_seconds: int, max_candidates: int, max_file_bytes: int, query_set: str = "general"
) -> tuple[list[Candidate], dict]:
    queries = TALK_QUERIES if query_set == "talk" else (
        "filetype:video nature",
        "filetype:video city",
        "filetype:video wildlife",
        "filetype:video animals",
        "filetype:video transport",
        "filetype:video sports",
        "filetype:video underwater",
        "filetype:video weather",
        "filetype:video landscape",
        "filetype:video architecture",
        "filetype:video music performance",
        "filetype:video workshop",
    )
    candidates: dict[str, Candidate] = {}
    rejected = defaultdict(int)
    seen_titles: set[str] = set()
    for query in queries:
        offset = 0
        for _ in range(12):
            data = request_json(
                COMMONS_API,
                {
                    "action": "query",
                    "format": "json",
                    "formatversion": "2",
                    "generator": "search",
                    "gsrsearch": query,
                    "gsrnamespace": "6",
                    "gsrlimit": "50",
                    "gsroffset": offset,
                    "prop": "imageinfo",
                    "iiprop": "url|size|mime|extmetadata|sha1",
                },
            )
            pages = data.get("query", {}).get("pages", [])
            if not pages:
                break
            for page in pages:
                title = str(page.get("title", ""))
                if title in seen_titles:
                    continue
                seen_titles.add(title)
                info = (page.get("imageinfo") or [{}])[0]
                if not str(info.get("mime", "")).startswith("video/"):
                    rejected["not-video"] += 1
                    continue
                metadata = info.get("extmetadata") or {}
                text_values = [title, info.get("url"), info.get("descriptionurl")]
                for key in ("ImageDescription", "Categories", "Credit", "Artist"):
                    text_values.append((metadata.get(key) or {}).get("value", ""))
                reason = reject_reason(*text_values)
                if reason:
                    rejected[reason] += 1
                    continue
                raw_license = str((metadata.get("LicenseUrl") or {}).get("value", ""))
                short_license = str((metadata.get("LicenseShortName") or {}).get("value", ""))
                name = license_name(raw_license, short_license)
                if name is None:
                    rejected["license-not-cleared"] += 1
                    continue
                size = int(info.get("size") or 0)
                duration = float(info.get("duration") or 0.0)
                if not (30 <= duration <= 3 * 60 * 60):
                    rejected["duration"] += 1
                    continue
                if not (0 < size <= max_file_bytes):
                    rejected["file-size"] += 1
                    continue
                author = strip_html((metadata.get("Artist") or {}).get("value", ""))
                if not author:
                    rejected["author-missing"] += 1
                    continue
                source_id = f"commons:{page.get('pageid')}"
                candidates[source_id] = Candidate(
                    source="wikimedia-commons",
                    source_id=source_id,
                    title=title,
                    video_url=str(info.get("url", "")),
                    landing_url=str(info.get("descriptionurl", "")),
                    author=author,
                    license=name,
                    license_url=raw_license or canonical_license_url(name),
                    bytes=size,
                    duration_sec=duration,
                    checksum=str(info.get("sha1", "")).lower(),
                    width=int(info.get("width") or 0),
                    height=int(info.get("height") or 0),
                    filename=Path(urlsplit(str(info.get("url", ""))).path).name,
                )
            if len(candidates) >= max_candidates:
                break
            if "gsroffset" not in data.get("continue", {}):
                break
            offset = int(data["continue"]["gsroffset"])
        enough_seconds = sum(c.duration_sec for c in candidates.values()) >= target_seconds
        # The talk set wants every query (studio, lecture, news...) represented;
        # candidate_plan trims it to the budget afterwards.
        if len(candidates) >= max_candidates or (enough_seconds and query_set != "talk"):
            break
        print(
            json.dumps(
                {
                    "event": "commons-discovery",
                    "query": query,
                    "candidates": len(candidates),
                    "seconds": round(sum(c.duration_sec for c in candidates.values()), 1),
                }
            ),
            flush=True,
        )
    return list(candidates.values()), {"rejected": dict(rejected), "queries": len(queries)}


def ia_query(license_url: str, query_set: str) -> str:
    query = f'mediatype:movies AND licenseurl:"{license_url}"'
    if query_set == "talk":
        query += " AND (" + " OR ".join(f"subject:{subject}" for subject in IA_TALK_SUBJECTS) + ")"
    return query


def ia_candidates(
    *, target_seconds: int, max_candidates: int, max_file_bytes: int, query_set: str = "general"
) -> tuple[list[Candidate], dict]:
    license_urls = (
        "http://creativecommons.org/licenses/by/2.0/",
        "http://creativecommons.org/licenses/by/3.0/",
        "http://creativecommons.org/licenses/by/4.0/",
        "http://creativecommons.org/publicdomain/mark/1.0/",
        "https://creativecommons.org/publicdomain/mark/1.0/",
        "https://creativecommons.org/publicdomain/zero/1.0/",
    )
    rows: list[Candidate] = []
    rejected = defaultdict(int)
    seen: set[str] = set()
    for license_url in license_urls:
        page = 1
        while page <= 10 and len(rows) < max_candidates:
            data = request_json(
                IA_SEARCH,
                {
                    "q": ia_query(license_url, query_set),
                    "fl[]": ["identifier", "title", "licenseurl", "creator", "item_size", "runtime"],
                    "rows": "50",
                    "page": str(page),
                    "output": "json",
                },
            )
            docs = data.get("response", {}).get("docs", [])
            if not docs:
                break
            for doc in docs:
                identifier = str(doc.get("identifier", ""))
                if not identifier or identifier in seen:
                    continue
                seen.add(identifier)
                reason = reject_reason(
                    identifier, doc.get("title"), doc.get("description"), doc.get("creator")
                )
                if reason:
                    rejected[reason] += 1
                    continue
                raw_license = str(doc.get("licenseurl", ""))
                name = license_name(raw_license)
                if name is None:
                    rejected["license-not-cleared"] += 1
                    continue
                metadata = request_json(f"{IA_METADATA}/{identifier}")
                files = metadata.get("files", [])
                videos = [
                    item
                    for item in files
                    if (
                        str(item.get("source", "")) == "original"
                        and str(item.get("format", "")).lower()
                        in {
                            "mpeg4",
                            "h.264",
                            "ogg video",
                            "webm",
                            "quicktime",
                            "matroska",
                            "mpeg2",
                        }
                    )
                    or (
                        str(item.get("name", "")).lower().endswith(
                            (".mp4", ".webm", ".ogv", ".mkv", ".mov")
                        )
                        and str(item.get("source", "")) == "original"
                    )
                ]
                videos.sort(
                    key=lambda item: (
                        int(item.get("size") or max_file_bytes),
                        str(item.get("name", "")),
                    )
                )
                if not videos:
                    rejected["original-video-missing"] += 1
                    continue
                item = videos[0]
                size = int(item.get("size") or 0)
                if not (0 < size <= max_file_bytes):
                    rejected["file-size"] += 1
                    continue
                creator = metadata.get("metadata", {}).get("creator") or doc.get("creator")
                if isinstance(creator, list):
                    creator = "; ".join(str(value) for value in creator)
                if not creator:
                    rejected["author-missing"] += 1
                    continue
                filename = str(item["name"])
                item_source = str(metadata.get("server") or "archive.org")
                duration = float(item.get("length") or 0.0)
                if duration <= 0:
                    runtime = doc.get("runtime")
                    if isinstance(runtime, list):
                        runtime = runtime[0] if runtime else None
                    duration = parse_duration(str(runtime or "0"))
                if not (30 <= duration <= 3 * 60 * 60):
                    rejected["duration"] += 1
                    continue
                rows.append(
                    Candidate(
                        source="internet-archive",
                        source_id=f"ia:{identifier}",
                        title=str(doc.get("title") or identifier),
                        video_url=f"https://{item_source}/download/{identifier}/{filename}",
                        landing_url=f"https://archive.org/details/{identifier}",
                        author=strip_html(creator),
                        license=name,
                        license_url=raw_license,
                        bytes=size,
                        duration_sec=duration,
                        checksum=str(item.get("sha1") or item.get("md5") or "").lower(),
                        width=int(item.get("width") or 0),
                        height=int(item.get("height") or 0),
                        filename=filename,
                    )
                )
                if len(rows) >= max_candidates or sum(c.duration_sec for c in rows) >= target_seconds:
                    break
            page += 1
        if len(rows) >= max_candidates or sum(c.duration_sec for c in rows) >= target_seconds:
            break
        print(
            json.dumps(
                {
                    "event": "ia-discovery",
                    "license": license_url,
                    "candidates": len(rows),
                    "seconds": round(sum(c.duration_sec for c in rows), 1),
                }
            ),
            flush=True,
        )
    return rows, {"rejected": dict(rejected)}


def parse_duration(value: str) -> float:
    match = re.fullmatch(r"(?:(\d+):)?(\d+):(\d+(?:\.\d+)?)", value.strip())
    if match:
        return int(match.group(1) or 0) * 3600 + int(match.group(2)) * 60 + float(match.group(3))
    if re.fullmatch(r"\d+(?:\.\d+)?", value.strip()):
        return float(value)
    return 0.0


def candidate_plan(
    candidates: list[Candidate],
    *,
    target_seconds: int,
    max_bytes: int,
    seed: int,
    max_per_author: int | None = None,
) -> list[Candidate]:
    random.Random(seed).shuffle(candidates)
    chosen: list[Candidate] = []
    per_author: dict[str, int] = defaultdict(int)
    seconds = 0
    transferred = 0
    for candidate in candidates:
        if transferred + candidate.bytes > max_bytes:
            continue
        author = candidate.author.strip().lower()
        if max_per_author is not None and per_author[author] >= max_per_author:
            continue
        per_author[author] += 1
        chosen.append(candidate)
        transferred += candidate.bytes
        seconds += int(candidate.duration_sec)
        if seconds >= target_seconds:
            break
    return chosen


def sha1_file(path: Path) -> str:
    digest = hashlib.sha1()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(8 * MIB), b""):
            digest.update(block)
    return digest.hexdigest()


def verify_remote_checksum(path: Path, candidate: Candidate) -> bool:
    if len(candidate.checksum) == 40:
        return sha1_file(path) == candidate.checksum
    if len(candidate.checksum) == 32:
        digest = hashlib.md5()
        with path.open("rb") as stream:
            for block in iter(lambda: stream.read(8 * MIB), b""):
                digest.update(block)
        return digest.hexdigest() == candidate.checksum
    return True


def download_file(candidate: Candidate, destination: Path, mib_per_second: float) -> int:
    destination.parent.mkdir(parents=True, exist_ok=True)
    part = destination.with_suffix(destination.suffix + ".part")
    offset = part.stat().st_size if part.exists() else 0
    if destination.exists() and destination.stat().st_size == candidate.bytes:
        if verify_remote_checksum(destination, candidate):
            return destination.stat().st_size
        destination.unlink()
    for attempt in range(8):
        headers = {"User-Agent": USER_AGENT}
        if offset:
            headers["Range"] = f"bytes={offset}-"
        request = Request(candidate.video_url, headers=headers)
        try:
            with HTTPS_OPENER.open(request, timeout=180) as response:
                append = bool(offset and response.status == 206)
                if not append:
                    offset = 0
                started = time.monotonic()
                total = 0
                mode = "ab" if append else "wb"
                with part.open(mode) as output:
                    while block := response.read(4 * MIB):
                        output.write(block)
                        total += len(block)
                        target = (offset + total) / (mib_per_second * MIB)
                        delay = target - (time.monotonic() - started)
                        if delay > 0:
                            time.sleep(delay)
            # A server may close the stream early without an error; resume from the
            # bytes on disk instead of failing the whole run on the size check.
            received = part.stat().st_size
            if not candidate.bytes or received >= candidate.bytes or attempt == 7:
                break
            offset = received
            time.sleep(min(900, 30 * (2**attempt)))
        except HTTPError as error:
            if error.code != 429 or attempt == 7:
                raise RuntimeError(
                    f"download failed for {candidate.source_id}: {error}"
                ) from error
            retry = error.headers.get("Retry-After")
            delay = float(retry) if retry and retry.isdigit() else min(900, 30 * (2**attempt))
            time.sleep(delay)
        except (URLError, TimeoutError, IncompleteRead, ConnectionError) as error:
            if attempt == 7:
                raise RuntimeError(
                    f"download failed for {candidate.source_id}: {error}"
                ) from error
            offset = part.stat().st_size if part.exists() else 0
            time.sleep(min(900, 30 * (2**attempt)))
    else:
        raise AssertionError("unreachable download retry state")
    if candidate.bytes and part.stat().st_size != candidate.bytes:
        raise RuntimeError(
            f"incomplete {candidate.source_id}: {part.stat().st_size} != {candidate.bytes}"
        )
    if not verify_remote_checksum(part, candidate):
        part.unlink()
        raise RuntimeError(f"checksum failed for {candidate.source_id}")
    os.replace(part, destination)
    return destination.stat().st_size


def dct_basis(repo: Path) -> np.ndarray:
    source = (repo / "crates/dupesift-fingerprint/src/dct_basis.rs").read_text(encoding="utf-8")
    values = [
        int(token.replace("_", ""), 16)
        for token in re.findall(r"0x[0-9a-fA-F_]{19}", source)
    ]
    if len(values) != 1024:
        raise RuntimeError(f"expected 1024 DCT basis values, found {len(values)}")
    return np.asarray(
        [struct.unpack(">d", value.to_bytes(8, "big"))[0] for value in values],
        dtype=np.float64,
    ).reshape(32, 32)


def frame_phash(image: np.ndarray, basis: np.ndarray) -> int:
    height, width = image.shape
    grid = np.empty((32, 32), dtype=np.float64)
    for ty in range(32):
        y0 = ty * height // 32
        y1 = min(max((ty + 1) * height // 32, y0 + 1), height)
        for tx in range(32):
            x0 = tx * width // 32
            x1 = min(max((tx + 1) * width // 32, x0 + 1), width)
            cell = image[y0:y1, x0:x1]
            grid[ty, tx] = int(cell.sum(dtype=np.uint64)) / cell.size
    low = basis[:, :8].T @ grid @ basis[:, :8]
    if float(np.square(low.flat[1:]).sum()) < 30_000.0:
        return 0
    ordered = np.sort(low, axis=None)
    median = (float(ordered[31]) + float(ordered[32])) / 2.0
    result = 0
    for index, coefficient in enumerate(low.flat):
        if coefficient > median:
            result |= 1 << (63 - index)
    return result


def decode_tier2_phashes(blob: bytes) -> list[int]:
    if blob[:4] != b"DPSF" or len(blob) < 8:
        raise ValueError("invalid tier2 blob")

    def varint(offset: int) -> tuple[int, int]:
        value = 0
        shift = 0
        while True:
            byte = blob[offset]
            offset += 1
            value |= (byte & 0x7F) << shift
            if byte < 0x80:
                return value, offset
            shift += 7

    count, offset = varint(6)
    result = []
    for _ in range(count):
        _, offset = varint(offset)
        phash, offset = varint(offset)
        result.append(phash)
    return result


def eval_reference(databases: Iterable[Path]) -> tuple[set[int], set[str], dict]:
    values: set[int] = set()
    sha1_stems: set[str] = set()
    paths: set[str] = set()
    blobs = 0
    for path in databases:
        with sqlite3.connect(path) as db:
            for (blob,) in db.execute("SELECT DISTINCT blob.data FROM fingerprint_refs refs JOIN fingerprint_blobs blob ON blob.id = refs.tier2_id WHERE refs.tier2_id IS NOT NULL"):
                values.update(value for value in decode_tier2_phashes(bytes(blob)) if value)
                blobs += 1
            for (raw_path,) in db.execute("SELECT path FROM files WHERE deleted_at IS NULL"):
                text = str(raw_path)
                paths.add(text.lower())
                stem = Path(text).stem.lower()
                if re.fullmatch(r"[0-9a-f]{20,64}", stem):
                    sha1_stems.add(stem)
    return values, sha1_stems, {"databases": len(list(databases)), "blobs": blobs, "phashes": len(values), "paths": len(paths)}


def phash_band_index(values: set[int]) -> dict[tuple[int, int], list[int]]:
    index: defaultdict[tuple[int, int], list[int]] = defaultdict(list)
    for value in values:
        chunks = (
            value & ((1 << 13) - 1),
            (value >> 13) & ((1 << 13) - 1),
            (value >> 26) & ((1 << 13) - 1),
            (value >> 39) & ((1 << 13) - 1),
            value >> 52,
        )
        for band, chunk in enumerate(chunks):
            index[(band, chunk)].append(value)
    return index


def near_eval_phash(value: int, index: dict[tuple[int, int], list[int]], max_distance: int = 4) -> int | None:
    chunks = (
        value & ((1 << 13) - 1),
        (value >> 13) & ((1 << 13) - 1),
        (value >> 26) & ((1 << 13) - 1),
        (value >> 39) & ((1 << 13) - 1),
        value >> 52,
    )
    checked: set[int] = set()
    best = max_distance + 1
    for band, chunk in enumerate(chunks):
        for reference in index.get((band, chunk), ()):
            if reference in checked:
                continue
            checked.add(reference)
            best = min(best, (reference ^ value).bit_count())
    return best if best <= max_distance else None


def probe_video(ffprobe: Path, video: Path) -> tuple[int, int, float]:
    command = [
        str(ffprobe),
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height,duration:format=duration",
        "-of",
        "json",
        str(video),
    ]
    result = subprocess.run(command, capture_output=True, text=True, check=False)
    if result.returncode:
        raise RuntimeError(f"ffprobe failed: {result.stderr[-2000:]}")
    data = json.loads(result.stdout)
    stream = data["streams"][0]
    duration = float(stream.get("duration") or data["format"]["duration"])
    return int(stream["width"]), int(stream["height"]), duration


def drain_stderr(pipe) -> list[str]:
    lines: list[str] = []
    for raw in iter(pipe.readline, b""):
        line = raw.decode("utf-8", errors="replace").strip()
        if line:
            lines.append(line)
            if len(lines) > 40:
                lines.pop(0)
    return lines


def decode_noref(
    ffmpeg: Path,
    ffprobe: Path,
    video: Path,
    frames_dir: Path,
    scratch: Path,
    basis: np.ndarray,
) -> tuple[list[int], int]:
    width, height, duration = probe_video(ffprobe, video)
    frames_dir.mkdir(parents=True, exist_ok=True)
    scratch.mkdir(parents=True, exist_ok=True)
    args = [
        str(ffmpeg),
        "-v",
        "error",
        "-hide_banner",
        "-nostdin",
        "-skip_frame",
        "noref",
        "-skip_loop_filter",
        "all",
        "-threads:v",
        "2",
        "-i",
        str(video),
        "-filter_complex",
        (
            "[0:v:0]split=2[grayin][rgbin];"
            "[grayin]select='isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)',"
            "showinfo,setparams=color_primaries=unknown:color_trc=unknown,format=gray[grayout];"
            "[rgbin]fps=1,setparams=color_primaries=unknown:color_trc=unknown,"
            "scale=320:320[rgbout]"
        ),
        "-map",
        "[grayout]",
        "-an",
        "-filter_threads",
        "1",
        "-threads:v",
        "1",
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "pipe:1",
        "-map",
        "[rgbout]",
        "-an",
        "-sn",
        "-dn",
        "-threads:v",
        "1",
        "-fps_mode",
        "passthrough",
        "-start_number",
        "0",
        str(frames_dir / "frame-%09d.png"),
    ]
    process = subprocess.Popen(
        args,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        creationflags=0x00004000 if os.name == "nt" else 0,
    )
    assert process.stdout is not None and process.stderr is not None
    with process.stdout, process.stderr, ThreadPoolExecutor(max_workers=1) as pool:
        try:
            errors = pool.submit(drain_stderr, process.stderr)
            frame_bytes = width * height
            hashes: list[int] = []
            while True:
                raw = process.stdout.read(frame_bytes)
                if not raw:
                    break
                if len(raw) != frame_bytes:
                    raise RuntimeError(
                        f"partial gray frame for {video.name}: {len(raw)} != {frame_bytes}"
                    )
                gray = np.frombuffer(raw, dtype=np.uint8).reshape(height, width)
                hashes.append(frame_phash(gray, basis))
            code = process.wait()
        except BaseException:
            # Stop the writer before joining the stderr reader, even on Ctrl+C.
            process.kill()
            process.wait()
            raise
        tail = errors.result()
    if code:
        raise RuntimeError(f"FFmpeg failed for {video.name}: {' | '.join(tail[-8:])}")
    return hashes, int(duration)


def frame_metrics(path: Path) -> tuple[np.ndarray, float, float]:
    with Image.open(path) as image:
        rgb = np.asarray(image.convert("RGB"), dtype=np.uint8)
    gray = rgb.mean(axis=2, dtype=np.float64)
    return rgb, float(gray.mean()), float(gray.std())


def accepted_manifest_rows(
    candidate: Candidate,
    video: Path,
    frames_dir: Path,
    phashes: list[int],
    eval_index: dict[tuple[int, int], list[int]],
    global_phashes: dict[int, str],
    data_root: Path,
    source_sha1: str,
) -> tuple[list[dict], dict]:
    rows: list[dict] = []
    counters = defaultdict(int)
    previous: int | None = None
    source_dir = data_root / "video-frames" / candidate.safe_id
    for index, png in enumerate(sorted(frames_dir.glob("frame-*.png"))):
        phash = phashes[index] if index < len(phashes) else 0
        rgb, mean, stddev = frame_metrics(png)
        if mean < 8.0 or mean > 248.0 or stddev < 3.0 or phash == 0:
            counters["black-flat"] += 1
            png.unlink()
            continue
        if previous is not None and (previous ^ phash).bit_count() <= 2:
            counters["near-duplicate"] += 1
            png.unlink()
            continue
        if near_eval_phash(phash, eval_index) is not None:
            counters["eval-overlap-phash"] += 1
            png.unlink()
            continue
        owner = global_phashes.get(phash)
        if owner is not None and owner != candidate.source_id:
            counters["cross-source-duplicate"] += 1
            png.unlink()
            continue
        previous = phash
        global_phashes[phash] = candidate.source_id
        relative = png.relative_to(data_root)
        rows.append(
            {
                "id": f"{candidate.safe_id}-frame-{index:09d}",
                "path": str(relative),
                "source": candidate.source,
                "source_id": candidate.source_id,
                "source_title": candidate.title,
                "video_id": candidate.source_id,
                "shot": candidate.source_id,
                "time_sec": index,
                "license": candidate.license,
                "license_url": candidate.license_url,
                "commercial_use_allowed": True,
                "training_inclusion": True,
                "release_eligible": True,
                "author": candidate.author,
                "attribution_url": candidate.landing_url,
                "original_url": candidate.video_url,
                "source_sha1": source_sha1,
                "sha256": hashlib.sha256(png.read_bytes()).hexdigest(),
                "phash_hex": f"{phash:016x}",
            }
        )
        counters["accepted"] += 1
    if rows:
        assert str(source_dir) == str(frames_dir)
    return rows, dict(counters)


def write_jsonl(path: Path, rows: Iterable[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    with temporary.open("w", encoding="utf-8") as stream:
        for row in rows:
            stream.write(json.dumps(row, ensure_ascii=False) + "\n")
    os.replace(temporary, path)


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [
        json.loads(line)
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]


def normalize_video_row(row: dict) -> dict:
    result = dict(row)
    if not result.get("license_url") and result.get("license"):
        result["license_url"] = canonical_license_url(str(result["license"]))
    return result


def merge_pilot(data_root: Path, video_rows: list[dict]) -> dict:
    openimages = [
        row
        for row in read_jsonl(data_root / "pilot-training.jsonl")
        if row.get("source") != "wikimedia-commons"
        and row.get("source") != "internet-archive"
    ]
    disc21 = read_jsonl(data_root / "pilot-validation-disc21.jsonl")
    all_rows = openimages + video_rows + disc21
    training = openimages + video_rows
    write_jsonl(data_root / "pilot.jsonl", all_rows)
    write_jsonl(data_root / "pilot-training.jsonl", training)
    return {
        "openimages_training_rows": len(openimages),
        "video_training_rows": len(video_rows),
        "training_rows": len(training),
        "disc21_validation_rows": len(disc21),
    }


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-root", type=Path, default=Path(r"D:\dupesift-distill\data"))
    parser.add_argument("--download-root", type=Path, default=Path(r"D:\dupesift-distill\download\licensed-video"))
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--ffmpeg", type=Path)
    parser.add_argument("--ffprobe", type=Path)
    parser.add_argument(
        "--query-set",
        choices=("general", "talk"),
        default="general",
        help="talk: interviews/lectures for same-background hard negatives; use its own --data-root",
    )
    parser.add_argument("--target-frames", type=int, default=75_000)
    parser.add_argument("--minimum-frames", type=int, default=50_000)
    parser.add_argument("--max-total-gib", type=float, default=40.0)
    parser.add_argument("--max-file-gib", type=float, default=2.0)
    parser.add_argument("--download-mib-s", type=float, default=6.0)
    parser.add_argument("--max-candidates", type=int, default=2_000)
    parser.add_argument("--seed", type=int, default=20261125)
    parser.add_argument("--plan-only", action="store_true")
    parser.add_argument("--skip-ia", action="store_true")
    parser.add_argument("--merge-only", action="store_true")
    parser.add_argument(
        "--eval-db",
        type=Path,
        action="append",
        default=[],
        help=(
            "eval DB whose videos must not leak into training (repeat for each corpus, e.g. "
            "<checkout>/data/eval/p0-synth-v2-precise-001/dupesift.db and the VCSL, FIVR, VCDB runs)"
        ),
    )
    return parser


def validate_paths(data_root: Path, download_root: Path) -> None:
    for path in (data_root, download_root):
        if path.drive.upper() != "D:" or not path.is_absolute():
            raise ValueError(f"large video data must stay on D:: {path}")


def main() -> int:
    args = build_parser().parse_args()
    # The talk set is an addition to the existing corpus (hard negatives), not a
    # stand-alone corpus, so it may be smaller.
    minimum_target = 10_000 if args.query_set == "talk" else 50_000
    if not (minimum_target <= args.target_frames <= 100_000):
        raise SystemExit(f"--target-frames must be {minimum_target:,}..100,000")
    if not (0 < args.minimum_frames <= args.target_frames):
        raise SystemExit("--minimum-frames must be positive and <= --target-frames")
    if not 0 < args.max_total_gib <= 40:
        raise SystemExit("--max-total-gib must be within (0, 40]")
    if args.download_mib_s <= 0:
        raise SystemExit("--download-mib-s must be positive")
    data_root = args.data_root.resolve()
    download_root = args.download_root.resolve()
    validate_paths(data_root, download_root)
    priority = set_below_normal_priority()
    data_root.mkdir(parents=True, exist_ok=True)
    download_root.mkdir(parents=True, exist_ok=True)

    video_manifest = data_root / "video-training.jsonl"
    if args.merge_only:
        rows = [normalize_video_row(row) for row in read_jsonl(video_manifest)]
        write_jsonl(video_manifest, rows)
        summary = merge_pilot(data_root, rows)
        print(json.dumps({"event": "merge-only", **summary}, indent=2))
        return 0

    repo = args.repo.resolve()
    ff_dir = (
        args.ffmpeg.parent
        if args.ffmpeg
        else Path(os.environ.get("DUPESIFT_FFMPEG_DIR", repo / "vendor/ffmpeg/windows-x86_64"))
    )
    ffmpeg = args.ffmpeg or ff_dir / "ffmpeg.exe"
    ffprobe = args.ffprobe or ff_dir / "ffprobe.exe"
    if not ffmpeg.is_file() or not ffprobe.is_file():
        raise FileNotFoundError(f"bundled FFmpeg not found under {ff_dir}")

    target_seconds = args.target_frames * 2
    max_file_bytes = int(args.max_file_gib * GIB)
    candidate_path = data_root / "video-candidates.jsonl"
    reused_plan = candidate_path.is_file() and not args.plan_only
    if reused_plan:
        selected = [
            Candidate(**row)
            for row in read_jsonl(candidate_path)
        ]
        selected = [
            Candidate(**{**asdict(candidate), "license_url": candidate.license_url or canonical_license_url(candidate.license)})
            for candidate in selected
        ]
        commons_stats = json.loads(
            (data_root / "video-download-plan.json").read_text(encoding="utf-8")
        ).get("commons", {})
        ia_stats = {"rejected": {}, "skipped": True, "reused_plan": True}
        candidates = selected
    else:
        candidates, commons_stats = commons_candidates(
            target_seconds=target_seconds,
            max_candidates=args.max_candidates,
            max_file_bytes=max_file_bytes,
            query_set=args.query_set,
        )
    if not reused_plan and sum(candidate.duration_sec for candidate in candidates) < target_seconds and not args.skip_ia:
        ia_rows, ia_stats = ia_candidates(
            target_seconds=target_seconds - int(sum(c.duration_sec for c in candidates)),
            max_candidates=max(args.max_candidates - len(candidates), 1),
            max_file_bytes=max_file_bytes,
            query_set=args.query_set,
        )
        candidates.extend(ia_rows)
    elif not reused_plan:
        ia_stats = {"rejected": {}, "skipped": True}
    if not reused_plan:
        selected = candidate_plan(
            candidates,
            target_seconds=target_seconds,
            max_bytes=int(args.max_total_gib * GIB),
            seed=args.seed,
            # One lecture series would otherwise fill the talk set; hard negatives
            # need many studios and speakers.
            max_per_author=3 if args.query_set == "talk" else None,
        )
    plan = {
        "priority": priority,
        "target_frames": args.target_frames,
        "minimum_frames": args.minimum_frames,
        "target_planned_seconds": target_seconds,
        "candidate_count": len(candidates),
        "selected_count": len(selected),
        "selected_bytes": sum(candidate.bytes for candidate in selected),
        "selected_seconds": int(sum(candidate.duration_sec for candidate in selected)),
        "max_total_bytes": int(args.max_total_gib * GIB),
        "download_mib_s": args.download_mib_s,
        "commons": commons_stats,
        "internet_archive": ia_stats,
        "license_breakdown": {
            name: sum(candidate.license == name for candidate in selected)
            for name in sorted({candidate.license for candidate in selected})
        },
    }
    plan_path = data_root / "video-download-plan.json"
    plan_path.write_text(json.dumps(plan, indent=2), encoding="utf-8")
    write_jsonl(candidate_path, [asdict(candidate) for candidate in selected])
    print(json.dumps({"event": "download-plan", **plan}, indent=2), flush=True)
    if plan["selected_bytes"] > plan["max_total_bytes"]:
        raise RuntimeError("selected transfer exceeds the approved 40 GiB budget")
    if args.plan_only:
        return 0
    if not selected:
        raise RuntimeError("no licensed video candidates selected")

    if not args.eval_db:
        raise ValueError("pass --eval-db for every eval corpus DB so training data excludes eval videos")
    eval_databases = [path.resolve() for path in args.eval_db]
    missing = [str(path) for path in eval_databases if not path.is_file()]
    if missing:
        raise FileNotFoundError(f"missing eval databases: {missing}")
    eval_hashes, eval_sha1_stems, eval_stats = eval_reference(eval_databases)
    eval_index = phash_band_index(eval_hashes)
    basis = dct_basis(repo)

    existing_rows = [normalize_video_row(row) for row in read_jsonl(video_manifest)]
    existing_ids = {row.get("source_id") for row in existing_rows}
    completed: dict[str, Candidate] = {
        candidate.source_id: candidate
        for candidate in selected
        if candidate.source_id in existing_ids
    }
    global_phashes: dict[int, str] = {}
    for row in existing_rows:
        value = row.get("phash_hex")
        if value:
            global_phashes[int(value, 16)] = str(row["source_id"])
    all_rows = list(existing_rows)
    source_report_path = data_root / "video-source-report.json"
    try:
        previous_source_reports = json.loads(source_report_path.read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        previous_source_reports = []
    reports_by_id = {
        str(report["source_id"]): normalize_video_row(report)
        for report in previous_source_reports
        if report.get("source_id")
    }
    source_reports = list(reports_by_id.values())
    transferred = 0
    accepted = len(all_rows)
    title_rejected = 0
    hash_rejected = 0
    for ordinal, candidate in enumerate(selected, start=1):
        if candidate.source_id in completed:
            print(
                json.dumps(
                    {
                        "event": "candidate-resume",
                        "ordinal": ordinal,
                        "source_id": candidate.source_id,
                        "accepted": accepted,
                    }
                ),
                flush=True,
            )
            continue
        if accepted >= args.target_frames:
            break
        suffix = Path(candidate.filename).suffix.lower() or ".bin"
        local_video = download_root / f"{candidate.safe_id}{suffix}"
        transferred += download_file(candidate, local_video, args.download_mib_s)
        source_sha1 = sha1_file(local_video)
        if source_sha1 in eval_sha1_stems:
            hash_rejected += 1
            local_video.unlink()
            continue
        if reject_reason(candidate.title, candidate.filename, candidate.landing_url, candidate.source_id):
            title_rejected += 1
            local_video.unlink()
            continue
        frames_dir = data_root / "video-frames" / candidate.safe_id
        if frames_dir.exists():
            shutil.rmtree(frames_dir)
        phashes, duration = decode_noref(
            ffmpeg,
            ffprobe,
            local_video,
            frames_dir,
            data_root / "video-scratch" / candidate.safe_id,
            basis,
        )
        rows, counters = accepted_manifest_rows(
            candidate,
            local_video,
            frames_dir,
            phashes,
            eval_index,
            global_phashes,
            data_root,
            source_sha1,
        )
        all_rows.extend(rows)
        accepted = len(all_rows)
        reports_by_id[candidate.source_id] = {
            **normalize_video_row(asdict(candidate)),
            "local_bytes": local_video.stat().st_size,
            "decoded_duration_sec": duration,
            "decoded_phash_frames": len(phashes),
            **counters,
        }
        source_reports = list(reports_by_id.values())
        source_report_path.write_text(
            json.dumps(source_reports, indent=2), encoding="utf-8"
        )
        write_jsonl(video_manifest, all_rows)
        print(
            json.dumps(
                {
                    "event": "candidate-complete",
                    "ordinal": ordinal,
                    "source": candidate.source,
                    "source_id": candidate.source_id,
                    "duration_sec": duration,
                    "accepted": len(rows),
                    "total_accepted": accepted,
                    "filter": counters,
                }
            ),
            flush=True,
        )
    if accepted < args.minimum_frames:
        raise RuntimeError(
            f"accepted {accepted} frames, below required minimum {args.minimum_frames}"
        )
    all_rows = all_rows[: args.target_frames]
    write_jsonl(video_manifest, all_rows)
    merge_summary = merge_pilot(data_root, all_rows)
    final_report = {
        **plan,
        **merge_summary,
        "eval_reference": eval_stats,
        "accepted_video_frames": len(all_rows),
        "transferred_bytes": transferred,
        "selected_downloads": len(source_reports),
        "title_rejections": title_rejected,
        "source_hash_rejections": hash_rejected,
        "frame_rejections": {
            key: sum(report.get(key, 0) for report in source_reports)
            for key in ("black-flat", "near-duplicate", "eval-overlap-phash", "cross-source-duplicate")
        },
        "license_frame_breakdown": {
            license: sum(row["license"] == license for row in all_rows)
            for license in sorted({row["license"] for row in all_rows})
        },
        "source_breakdown": {
            source: sum(row["source"] == source for row in all_rows)
            for source in sorted({row["source"] for row in all_rows})
        },
        "video_manifest": str(video_manifest),
        "training_manifest": str(data_root / "pilot-training.jsonl"),
    }
    (data_root / "video-pilot-report.json").write_text(
        json.dumps(final_report, indent=2), encoding="utf-8"
    )
    print(json.dumps({"event": "complete", **final_report}, indent=2), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
