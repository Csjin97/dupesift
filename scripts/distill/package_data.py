#!/usr/bin/env python3
"""Build and verify the auditable D: training-data tar for the H 255 PC."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import tarfile
from datetime import date


REQUIRED_DATA_FILES = (
    "pilot.jsonl",
    "pilot-training.jsonl",
    "pilot-validation-disc21.jsonl",
    "pilot-download-plan.json",
    "pilot-download-report.json",
    "video-training.jsonl",
    "video-candidates.jsonl",
    "video-download-plan.json",
    "video-pilot-report.json",
    "video-source-report.json",
)
REQUIRED_DATA_DIRS = (
    "openimages-v7",
    "video-frames",
    "disc21-validation",
)


def set_below_normal() -> None:
    if os.name != "nt":
        return
    import ctypes

    kernel32 = ctypes.windll.kernel32
    kernel32.SetPriorityClass.argtypes = (ctypes.c_void_p, ctypes.c_uint)
    if not kernel32.SetPriorityClass(kernel32.GetCurrentProcess(), 0x00004000):
        raise OSError("SetPriorityClass failed")


def files_under(root: Path) -> list[Path]:
    return sorted(path for path in root.rglob("*") if path.is_file())


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(8 * 1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--distill-root", type=Path, default=Path(r"D:\dupesift-distill")
    )
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    root = args.distill_root.resolve()
    data = root / "data"
    if root.drive.upper() != "D:":
        raise SystemExit("packaging root must be on D:")
    set_below_normal()
    selected: list[Path] = []
    for name in REQUIRED_DATA_DIRS:
        path = data / name
        if not path.is_dir():
            raise FileNotFoundError(path)
        selected.extend(files_under(path))
    for name in REQUIRED_DATA_FILES:
        path = data / name
        if not path.is_file():
            raise FileNotFoundError(path)
        selected.append(path)
    selected = sorted(set(selected))
    source_bytes = sum(path.stat().st_size for path in selected)
    counts = {
        "openimages_files": len(files_under(data / "openimages-v7")),
        "video_frames": len(files_under(data / "video-frames")),
        "disc21_validation_files": len(files_under(data / "disc21-validation")),
        "manifest_report_files": len(REQUIRED_DATA_FILES),
        "all_files": len(selected),
        "source_bytes": source_bytes,
    }
    readme = (
        "dupesift distillation transfer\n"
        f"created={date.today().isoformat()}\n\n"
        "Extract on the H 255 PC so the data lands at:\n"
        "  D:\\dupesift-distill\\data\n\n"
        "On that PC:\n"
        "  tar -xf dupesift-distill-data-YYYYMMDD.tar -C D:\\\n\n"
        "Pilot training manifest:\n"
        "  D:\\dupesift-distill\\data\\pilot-training.jsonl\n"
        "Validation manifest (DISC21 only; never training):\n"
        "  D:\\dupesift-distill\\data\\pilot-validation-disc21.jsonl\n\n"
        f"Counts: {json.dumps(counts, sort_keys=True)}\n"
    )
    readme_path = root / "transfer" / "README-transfer.txt"
    output = args.output or (
        root / "transfer" / f"dupesift-distill-data-{date.today():%Y%m%d}.tar"
    )
    if output.resolve().drive.upper() != "D:":
        raise SystemExit("tar output must be on D:")
    output.parent.mkdir(parents=True, exist_ok=True)
    readme_path.write_text(readme, encoding="utf-8")
    if output.exists():
        output.unlink()
    members: dict[str, Path] = {}
    for path in selected:
        archive_name = Path("dupesift-distill") / path.relative_to(root)
        members[archive_name.as_posix()] = path
    members["dupesift-distill/transfer/README-transfer.txt"] = readme_path
    with tarfile.open(output, mode="w:") as archive:
        for archive_name, path in members.items():
            archive.add(path, arcname=archive_name, recursive=False)
    tar_sha = sha256(output)
    with tarfile.open(output, mode="r:") as archive:
        regular = [member for member in archive.getmembers() if member.isfile()]
        names = [member.name for member in regular]
        tar_bytes = sum(member.size for member in regular)
    expected_names = sorted(members)
    verified = names == expected_names
    expected_bytes = source_bytes + readme_path.stat().st_size
    if not verified or tar_bytes != expected_bytes:
        raise RuntimeError(
            f"tar verification failed: names={verified}, bytes={tar_bytes}/{expected_bytes}"
        )
    report = {
        **counts,
        "readme_bytes": readme_path.stat().st_size,
        "archive_members": len(expected_names),
        "archive_payload_bytes": tar_bytes,
        "tar_bytes": output.stat().st_size,
        "tar_sha256": tar_sha,
        "output": str(output),
    }
    output.with_suffix(output.suffix + ".json").write_text(
        json.dumps(report, indent=2), encoding="utf-8"
    )
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
