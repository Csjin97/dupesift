"""Manifest data pipeline with copy-detection attacks and temporal positives."""

from __future__ import annotations

import io
import json
import random
from pathlib import Path
from typing import Sequence

import numpy as np
from PIL import Image, ImageDraw, ImageEnhance, ImageFilter
import torch
from torch.utils.data import Dataset

from common import (
    EMBEDDING_DIMS,
    PREPROCESS_VERSION,
    ManifestEntry,
    normalize_rgb,
    sha256,
)

JPEG_QUALITIES = (12, 18, 25, 35, 48, 65)
NOREF_JITTER_SECONDS = (-0.7, 0.4)


class TeacherCache:
    def __init__(self, directory: Path, manifest: Path):
        self.directory = directory.resolve()
        metadata_path = self.directory / "metadata.json"
        metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
        expected_hash = sha256(manifest)
        if metadata.get("manifest_sha256") != expected_hash:
            raise ValueError("teacher cache was built for a different manifest")
        if metadata.get("preprocessing_version") != PREPROCESS_VERSION:
            raise ValueError("teacher cache preprocessing version differs")
        if int(metadata.get("dims", 0)) != EMBEDDING_DIMS:
            raise ValueError("teacher cache is not a 512-d descriptor cache")
        self.metadata = metadata
        self.shard_size = int(metadata["shard_size"])
        self.count = int(metadata["count"])
        self._mapped: dict[int, np.memmap] = {}

    def shard_path(self, shard: int) -> Path:
        return self.directory / f"shard-{shard:05d}.npy"

    def __len__(self) -> int:
        return self.count

    def __getitem__(self, index: int) -> np.ndarray:
        if index < 0 or index >= self.count:
            raise IndexError(index)
        shard = index // self.shard_size
        if shard not in self._mapped:
            path = self.shard_path(shard)
            mapped = np.load(path, mmap_mode="r")
            if mapped.ndim != 2 or mapped.shape[1] != EMBEDDING_DIMS:
                raise ValueError(f"invalid teacher cache shard: {path}")
            self._mapped[shard] = mapped
        return np.asarray(
            self._mapped[shard][index - shard * self.shard_size],
            dtype=np.float32,
        ).copy()

    def close(self) -> None:
        for mapped in self._mapped.values():
            del mapped
        self._mapped.clear()


def _crop_resize(image: Image.Image, size: int) -> Image.Image:
    width, height = image.size
    scale = random.uniform(0.65, 1.0)
    crop_w = max(1, round(width * scale * random.uniform(0.85, 1.15)))
    crop_h = max(1, round(height * scale * random.uniform(0.85, 1.15)))
    crop_w = min(width, crop_w)
    crop_h = min(height, crop_h)
    left = random.randint(0, width - crop_w)
    top = random.randint(0, height - crop_h)
    return image.crop((left, top, left + crop_w, top + crop_h)).resize(
        (size, size), Image.Resampling.BILINEAR
    )


def _pip(image: Image.Image) -> Image.Image:
    width, height = image.size
    scale = random.uniform(0.30, 0.60)
    inset = image.resize((round(width * scale), round(height * scale)), Image.Resampling.BILINEAR)
    border = max(1, round(min(width, height) * 0.01))
    bordered = Image.new(
        "RGB",
        (inset.width + 2 * border, inset.height + 2 * border),
        random.choice(((0, 0, 0), (255, 255, 255))),
    )
    bordered.paste(inset, (border, border))
    left = random.randint(0, width - bordered.width)
    top = random.randint(0, height - bordered.height)
    canvas = image.copy()
    canvas.paste(bordered, (left, top))
    return canvas


def _overlay_text(image: Image.Image) -> Image.Image:
    output = image.copy()
    draw = ImageDraw.Draw(output, "RGBA")
    width, height = output.size
    text = random.choice(("COPY", "NEWS", "LIVE", "DUPESIFT", "FRAME 01"))
    x = random.randint(0, max(0, width // 2))
    y = random.randint(0, max(0, height - max(8, height // 10)))
    draw.rectangle(
        (max(0, x - 4), max(0, y - 2), min(width, x + width // 2), min(height, y + height // 8)),
        fill=(0, 0, 0, random.randint(96, 180)),
    )
    draw.text((x, y), text, fill=(255, 255, 255, random.randint(180, 255)))
    return output


def _border(image: Image.Image) -> Image.Image:
    width, height = image.size
    amount = random.randint(max(1, width // 40), max(2, width // 12))
    color = random.choice(((0, 0, 0), (255, 255, 255), (12, 24, 40)))
    canvas = Image.new("RGB", (width + 2 * amount, height + 2 * amount), color)
    canvas.paste(image, (amount, amount))
    return canvas.resize((width, height), Image.Resampling.BILINEAR)


def jpeg_compression_proxy(
    image: Image.Image, *, quality: int | None = None, subsampling: int | None = None
) -> Image.Image:
    """Approximate H.264/HEVC codec damage with a fast image-only proxy."""
    quality = random.choice(JPEG_QUALITIES) if quality is None else quality
    subsampling = random.choice((0, 1, 2)) if subsampling is None else subsampling
    if quality < 1 or quality > 100:
        raise ValueError("JPEG quality must be in 1..=100")
    if subsampling not in (0, 1, 2):
        raise ValueError("JPEG subsampling must be 0, 1, or 2")
    buffer = io.BytesIO()
    image.convert("RGB").save(
        buffer,
        format="JPEG",
        quality=quality,
        subsampling=subsampling,
        optimize=False,
    )
    buffer.seek(0)
    with Image.open(buffer) as compressed:
        return compressed.convert("RGB")


def no_loop_filter_proxy(
    image: Image.Image, *, block_size: int | None = None, strength: float | None = None
) -> Image.Image:
    """Approximate visible macroblock edges from a decode without loop filtering."""
    block_size = random.choice((4, 8, 12, 16)) if block_size is None else block_size
    strength = random.uniform(0.35, 0.70) if strength is None else strength
    if block_size < 2:
        raise ValueError("block size must be at least 2")
    if not 0.0 <= strength <= 1.0:
        raise ValueError("blocking strength must be in 0..=1")
    width, height = image.size
    small_size = (
        max(1, (width + block_size - 1) // block_size),
        max(1, (height + block_size - 1) // block_size),
    )
    blocked = image.resize(small_size, Image.Resampling.BOX).resize(
        image.size, Image.Resampling.NEAREST
    )
    return Image.blend(image, blocked, strength)


def augment_for_student(path: Path, size: int, *, attacks: bool = True) -> torch.Tensor:
    with Image.open(path) as source:
        image = source.convert("RGB")
    if attacks:
        image = _crop_resize(image, size)
        if random.random() < 0.5:
            image = ImageEnhance.Color(image).enhance(random.uniform(0.65, 1.35))
        if random.random() < 0.5:
            image = ImageEnhance.Brightness(image).enhance(random.uniform(0.65, 1.35))
        if random.random() < 0.4:
            image = image.filter(ImageFilter.GaussianBlur(random.uniform(0.3, 2.0)))
        if random.random() < 0.45:
            image = jpeg_compression_proxy(image)
        if random.random() < 0.35:
            image = no_loop_filter_proxy(image)
        if random.random() < 0.5:
            image = image.transpose(Image.Transpose.FLIP_LEFT_RIGHT)
        if random.random() < 0.25:
            image = _pip(image)
        if random.random() < 0.25:
            image = _border(image)
        if random.random() < 0.25:
            image = _overlay_text(image)
    else:
        image = image.resize((size, size), Image.Resampling.BILINEAR)
    return torch.from_numpy(normalize_rgb(np.asarray(image, dtype=np.uint8)))


class DistillationDataset(Dataset):
    def __init__(
        self,
        entries: Sequence[ManifestEntry],
        cache: TeacherCache,
        *,
        input_size: int,
        attacks: bool = True,
        temporal_seconds: tuple[int, int] = (1, 5),
        temporal_jitter_seconds: tuple[float, float] = NOREF_JITTER_SECONDS,
        max_images: int | None = None,
        hard_negatives: dict[int, list[int]] | None = None,
    ):
        cache_indexes = [entry.cache_index for entry in entries]
        if cache_indexes and max(cache_indexes) >= len(cache):
            raise ValueError(
                f"manifest/cache length mismatch: max cache index "
                f"{max(cache_indexes)} vs {len(cache)} rows"
            )
        self.entries = list(entries[:max_images] if max_images else entries)
        self.cache = cache
        self.input_size = input_size
        self.attacks = attacks
        self.temporal_seconds = temporal_seconds
        self.temporal_jitter_seconds = temporal_jitter_seconds
        self.by_shot: dict[str, list[int]] = {}
        for index, entry in enumerate(self.entries):
            self.by_shot.setdefault(entry.shot, []).append(index)
        low, high = temporal_seconds
        if low < 1 or high < low:
            raise ValueError(f"invalid temporal range: {temporal_seconds}")
        jitter_low, jitter_high = temporal_jitter_seconds
        if jitter_low > jitter_high:
            raise ValueError(f"invalid temporal jitter: {temporal_jitter_seconds}")
        # None keeps the original batch keys; a dict (even empty) adds negative keys.
        self.hard_negatives = hard_negatives
        if hard_negatives is not None:
            for anchor, negatives in hard_negatives.items():
                if not 0 <= anchor < len(self.entries) or any(
                    not 0 <= negative < len(self.entries) for negative in negatives
                ):
                    raise ValueError("hard-negative index outside the dataset")

    def __len__(self) -> int:
        return len(self.entries)

    def temporal_partner(self, index: int) -> int | None:
        entry = self.entries[index]
        low, high = self.temporal_seconds
        candidates = [
            candidate
            for candidate in self.by_shot.get(entry.shot, ())
            if low <= abs(self.entries[candidate].time_sec - entry.time_sec) <= high
        ]
        if not candidates:
            return None
        nominal = random.choice(candidates)
        target = self.entries[nominal].time_sec + random.uniform(
            *self.temporal_jitter_seconds
        )
        return min(
            candidates,
            key=lambda candidate: (
                abs(self.entries[candidate].time_sec - target),
                candidate,
            ),
        )

    def __getitem__(self, index: int) -> dict[str, torch.Tensor | bool | int]:
        partner = self.temporal_partner(index)
        temporal_valid = partner is not None
        if partner is None:
            partner = index
        item = self._base_item(index, partner, temporal_valid)
        if self.hard_negatives is not None:
            candidates = self.hard_negatives.get(index)
            negative = random.choice(candidates) if candidates else index
            item["negative"] = augment_for_student(
                self.entries[negative].path, self.input_size, attacks=self.attacks
            )
            item["teacher_negative"] = torch.from_numpy(
                self.cache[self.entries[negative].cache_index]
            )
            item["negative_valid"] = bool(candidates)
        return item

    def _base_item(
        self, index: int, partner: int, temporal_valid: bool
    ) -> dict[str, torch.Tensor | bool | int]:
        return {
            "anchor": augment_for_student(
                self.entries[index].path, self.input_size, attacks=self.attacks
            ),
            "temporal": augment_for_student(
                self.entries[partner].path, self.input_size, attacks=self.attacks
            ),
            "teacher_anchor": torch.from_numpy(
                self.cache[self.entries[index].cache_index]
            ),
            "teacher_temporal": torch.from_numpy(
                self.cache[self.entries[partner].cache_index]
            ),
            "temporal_valid": temporal_valid,
            "anchor_index": index,
            "partner_index": partner,
        }


def manifest_temporal_pairs(entries: Sequence[ManifestEntry]) -> list[tuple[int, int]]:
    dataset = DistillationDataset.__new__(DistillationDataset)
    dataset.entries = list(entries)
    dataset.by_shot = {}
    dataset.temporal_seconds = (1, 5)
    dataset.temporal_jitter_seconds = (0.0, 0.0)
    for index, entry in enumerate(entries):
        dataset.by_shot.setdefault(entry.shot, []).append(index)
    pairs = []
    for index in range(len(entries)):
        for candidate in dataset.by_shot[entries[index].shot]:
            delta = entries[candidate].time_sec - entries[index].time_sec
            if 1 <= delta <= 5:
                pairs.append((index, candidate))
    return pairs
