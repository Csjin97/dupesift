#!/usr/bin/env python3
"""Train a student descriptor against cached SSCD teacher embeddings."""

from __future__ import annotations

import argparse
import gc
import json
import math
import os
from pathlib import Path
import random
import statistics
import time

import numpy as np
import torch
from torch import nn
from torch.nn import functional as F
from torch.utils.data import DataLoader

from common import EMBEDDING_DIMS, read_manifest, seed_everything
from data import DistillationDataset, TeacherCache
from hard_negatives import load_hard_negatives
from memory_bank import EmbeddingMemoryBank
from model import StudentDescriptor, select_torch_device
from qat import (
    WEIGHT_QMAX,
    QatConfig,
    fold_batch_norms,
    freeze_observers,
    observers_frozen,
    observers_ready,
    prepare_qat,
)


PRESETS = {
    "smoke": {"epochs": 1, "batch_size": 8, "max_images": 320},
    "pilot": {"epochs": 5, "batch_size": 8, "max_images": 50_000},
    "full": {"epochs": 30, "batch_size": 64, "max_images": 1_000_000},
}


def scheduled_lr(
    step: int,
    total_steps: int,
    warmup_steps: int,
    base_lr: float,
    min_lr: float,
) -> float:
    if warmup_steps > 0 and step < warmup_steps:
        return base_lr * float(step + 1) / float(warmup_steps)
    decay_steps = max(1, total_steps - warmup_steps)
    progress = min(max(float(step - warmup_steps) / float(decay_steps), 0.0), 1.0)
    return min_lr + 0.5 * (base_lr - min_lr) * (1.0 + math.cos(math.pi * progress))


class ModelEma:
    def __init__(self, model: nn.Module, decay: float):
        self.decay = float(decay)
        self.shadow = {
            key: value.detach().clone() for key, value in model.state_dict().items()
        }

    @torch.no_grad()
    def update(self, model: nn.Module, step: int) -> None:
        decay = min(self.decay, (1.0 + float(step)) / (10.0 + float(step)))
        for key, value in model.state_dict().items():
            target = self.shadow[key]
            if target.is_floating_point():
                target.mul_(decay).add_(value.detach(), alpha=1.0 - decay)
            else:
                target.copy_(value.detach())

    def state_dict(self) -> dict[str, torch.Tensor]:
        return self.shadow

    def load_state_dict(self, state: dict[str, torch.Tensor] | None) -> None:
        if state is None:
            return
        for key, target in self.shadow.items():
            if key in state:
                target.copy_(state[key].to(device=target.device, dtype=target.dtype))


def relational_loss(
    student: torch.Tensor,
    teacher: torch.Tensor,
    memory_bank: EmbeddingMemoryBank | None,
) -> tuple[torch.Tensor, dict[str, int | float]]:
    batch = student.shape[0]
    mask = ~torch.eye(batch, dtype=torch.bool, device=student.device)
    squared_error = torch.tensor(0.0, dtype=student.dtype, device=student.device)
    pair_count = 0
    if mask.any():
        teacher_similarity = teacher @ teacher.T
        student_similarity = student @ student.T
        difference = student_similarity[mask] - teacher_similarity[mask]
        squared_error = squared_error + difference.square().sum()
        pair_count = int(difference.numel())
    bank_pair_count = 0
    if memory_bank is not None:
        bank_squared_error, bank_pair_count = memory_bank.cross_relational_squared_error(
            student, teacher
        )
        squared_error = squared_error + bank_squared_error
        pair_count += bank_pair_count
    value = squared_error / pair_count if pair_count else student.sum() * 0.0
    return value, {
        "bank_pairs": bank_pair_count,
        "bank_filled": memory_bank.count if memory_bank is not None else 0,
        "total_pairs": pair_count,
    }


def distillation_losses(
    student: torch.Tensor,
    teacher: torch.Tensor,
    *,
    temporal_valid: torch.Tensor,
    temporal_start: int,
    cosine_weight: float,
    mse_weight: float,
    relational_weight: float,
    temporal_weight: float,
    memory_bank: EmbeddingMemoryBank | None = None,
) -> tuple[torch.Tensor, dict[str, float | int]]:
    teacher = F.normalize(teacher, dim=1, eps=1e-7)
    point_cosine = (1.0 - (student * teacher).sum(dim=1)).mean()
    point_mse = F.mse_loss(student, teacher)
    relational, relation_metrics = relational_loss(student, teacher, memory_bank)
    anchors = student[:temporal_start]
    temporal = student[temporal_start:]
    if temporal_valid.any():
        temporal_loss = (
            1.0 - (anchors[temporal_valid] * temporal[temporal_valid]).sum(dim=1)
        ).mean()
    else:
        temporal_loss = point_cosine * 0.0
    loss = (
        cosine_weight * point_cosine
        + mse_weight * point_mse
        + relational_weight * relational
        + temporal_weight * temporal_loss
    )
    metrics = {
        "cosine": float(point_cosine.detach().cpu()),
        "mse": float(point_mse.detach().cpu()),
        "relational_mse": float(relational.detach().cpu()),
        **relation_metrics,
        "temporal": float(temporal_loss.detach().cpu()),
        "loss": float(loss.detach().cpu()),
    }
    return loss, metrics


def hard_negative_loss(
    anchor: torch.Tensor,
    negative: torch.Tensor,
    teacher_negative: torch.Tensor,
    valid: torch.Tensor,
    *,
    margin: float,
) -> tuple[torch.Tensor, torch.Tensor, dict[str, float | int]]:
    """Hinge on student cosine(anchor, hard negative) above `margin`.

    Also returns the negatives' own point-cosine distillation term so pushing
    them away from the anchor does not let them drift off the teacher space.
    Rows without a mined negative (`valid` false) contribute nothing.
    """
    teacher_negative = F.normalize(teacher_negative, dim=1, eps=1e-7)
    similarity = (anchor * negative).sum(dim=1)
    point = 1.0 - (negative * teacher_negative).sum(dim=1)
    # Masked means instead of boolean indexing: no host sync on the accelerator.
    mask = valid.to(similarity.dtype)
    count = mask.sum()
    denominator = count.clamp_min(1.0)
    hinge = (F.relu(similarity - margin) * mask).sum() / denominator
    point_loss = (point * mask).sum() / denominator
    detached = similarity.detach()
    return hinge, point_loss, {
        # Device tensors; host_metrics() converts them only when logged or saved.
        "negative_pairs": count.detach(),
        "negative_cosine_mean": (detached * mask).sum() / denominator,
        "negative_active_share": ((detached > margin).to(mask.dtype) * mask).sum() / denominator,
        "negative_hinge": hinge.detach(),
        "negative_point_cosine": point_loss.detach(),
    }


def host_metrics(metrics: dict) -> dict[str, float | int]:
    """Copy device-tensor metrics to Python numbers (one sync, at log/save time)."""
    result: dict[str, float | int] = {}
    for key, value in metrics.items():
        if isinstance(value, torch.Tensor):
            value = value.detach().cpu().item()
        result[key] = value
    return result


def checkpoint_name(path: Path | None) -> str | None:
    # File name only: config.json and checkpoints may be shared; local paths must not leak.
    return path.name if path is not None else None


def load_init_weights(model: nn.Module, path: Path, args: argparse.Namespace) -> dict:
    """Load FP32 weights only; returns the init checkpoint's config."""
    payload = torch.load(path, map_location="cpu", weights_only=False)
    config = payload.get("config", {})
    if config.get("backbone") != args.backbone:
        raise ValueError(
            f"init checkpoint backbone is {config.get('backbone')}, not {args.backbone}"
        )
    if int(config.get("input_size", args.input_size)) != args.input_size:
        raise ValueError(
            f"init checkpoint input size is {config.get('input_size')}, not {args.input_size}"
        )
    if config.get("qat"):
        raise ValueError("init checkpoint must be an FP32 (non-QAT) checkpoint")
    if config.get("bn_folded"):  # an earlier fine-tune: replay its structure
        fold_batch_norms(model, torch.zeros((1, 3, args.input_size, args.input_size)))
    model.load_state_dict(payload["model"])
    return config


# Settings that define a run: resuming with any of them changed would silently
# continue a different objective or data order under the same checkpoint name.
RESUME_IDENTITY_KEYS = (
    "backbone",
    "input_size",
    "output_dims",
    "seed",
    "manifest_sha256",
    "max_images",
    "attacks",
    "memory_bank_size",
    "loss",
    "qat",
    "bn_folded",
    "hard_negatives",
)


def resume_mismatches(saved: dict, current: dict) -> list[str]:
    differing = []
    for key in RESUME_IDENTITY_KEYS:
        if key not in saved and key not in ("qat", "bn_folded", "hard_negatives"):
            continue  # recorded only by newer runs
        if (saved.get(key) or None) != (current.get(key) or None):
            differing.append(key)
    return differing


def to_cpu(value):
    if isinstance(value, torch.Tensor):
        return value.detach().cpu()
    if isinstance(value, dict):
        return {key: to_cpu(item) for key, item in value.items()}
    if isinstance(value, list):
        return [to_cpu(item) for item in value]
    if isinstance(value, tuple):
        return tuple(to_cpu(item) for item in value)
    return value


def save_checkpoint(
    path: Path,
    *,
    model: nn.Module,
    optimizer: torch.optim.Optimizer,
    epoch: int,
    batch_in_epoch: int,
    global_step: int,
    config: dict,
    last_metrics: dict[str, float],
    memory_bank: EmbeddingMemoryBank | None = None,
    ema_state: dict[str, torch.Tensor] | None = None,
) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    torch.save(
        {
            "format_version": 1,
            "model": to_cpu(model.state_dict()),
            "optimizer": to_cpu(optimizer.state_dict()),
            "epoch": epoch,
            "batch_in_epoch": batch_in_epoch,
            "global_step": global_step,
            "config": config,
            "last_metrics": host_metrics(last_metrics),
            "memory_bank": memory_bank.state_dict() if memory_bank is not None else None,
            "ema": to_cpu(ema_state) if ema_state is not None else None,
            "rng_python": random.getstate(),
            "rng_numpy": np.random.get_state(),
            "rng_torch": torch.get_rng_state(),
        },
        temporary,
    )
    os.replace(temporary, path)


def oom_error(error: RuntimeError) -> bool:
    message = str(error).lower()
    return any(
        marker in message
        for marker in (
            "out of memory",
            "not enough memory",
            "insufficient memory",
            "allocat",
        )
    )


def synchronize_device(device: torch.device) -> None:
    if device.type == "cuda":
        torch.cuda.synchronize(device)


def release_device_memory(device: torch.device) -> None:
    gc.collect()
    if device.type == "cuda":
        torch.cuda.empty_cache()


def probe_batch_sizes(
    *,
    model: nn.Module,
    device: torch.device,
    input_size: int,
    max_batch: int,
    steps: int,
    seed: int,
    memory_bank: EmbeddingMemoryBank | None,
    hard_negative_margin: float | None = None,
) -> dict:
    """Largest batch that fits. With `hard_negative_margin` each step also keeps
    the third (hard-negative) forward graph alive, as training does."""
    candidates = []
    candidate = 1
    while candidate <= max_batch:
        candidates.append(candidate)
        candidate *= 2
    if candidates[-1] != max_batch:
        candidates.append(max_batch)
    generator = torch.Generator()
    generator.manual_seed(seed)
    results = []
    largest = None
    for batch_size in candidates:
        optimizer = torch.optim.AdamW(model.parameters(), lr=1e-3)
        times = []
        try:
            model.train()
            for step in range(steps + 1):
                anchor = torch.randn(
                    (batch_size, 3, input_size, input_size), generator=generator
                ).to(device)
                temporal = torch.randn(
                    (batch_size, 3, input_size, input_size), generator=generator
                ).to(device)
                teacher = F.normalize(
                    torch.randn(
                        (batch_size * 2, EMBEDDING_DIMS), generator=generator
                    ),
                    dim=1,
                ).to(device)
                started = time.perf_counter()
                student = torch.cat((model(anchor), model(temporal)), dim=0)
                loss, _ = distillation_losses(
                    student,
                    teacher,
                    temporal_valid=torch.zeros(
                        batch_size, dtype=torch.bool, device=device
                    ),
                    temporal_start=batch_size,
                    cosine_weight=1.0,
                    mse_weight=0.1,
                    relational_weight=0.5,
                    temporal_weight=0.0,
                    memory_bank=memory_bank,
                )
                if hard_negative_margin is not None:
                    negative = torch.randn(
                        (batch_size, 3, input_size, input_size), generator=generator
                    ).to(device)
                    hinge, negative_point, _ = hard_negative_loss(
                        student[:batch_size],
                        model(negative),
                        teacher[:batch_size],
                        torch.ones(batch_size, dtype=torch.bool, device=device),
                        margin=hard_negative_margin,
                    )
                    loss = loss + hinge + negative_point
                optimizer.zero_grad(set_to_none=True)
                loss.backward()
                optimizer.step()
                synchronize_device(device)
                if step:
                    times.append((time.perf_counter() - started) * 1000.0)
            largest = {
                "batch_size": batch_size,
                "step_ms_mean": statistics.fmean(times),
                "step_ms_min": min(times),
                "step_ms_max": max(times),
                "fits": True,
            }
            results.append(largest)
        except RuntimeError as error:
            if not oom_error(error):
                raise
            results.append(
                {
                    "batch_size": batch_size,
                    "fits": False,
                    "error": str(error).splitlines()[0],
                }
            )
            release_device_memory(device)
            break
        finally:
            optimizer.zero_grad(set_to_none=True)
            release_device_memory(device)
    if largest is None:
        raise RuntimeError("no positive training batch size fit the selected device")
    return {"device": str(device), "largest": largest, "attempts": results}


def worker_seed(seed: int):
    worker_seed_value = torch.initial_seed() % (2**32)
    random.seed(worker_seed_value)
    np.random.seed(worker_seed_value)


def train(args: argparse.Namespace) -> dict:
    seed_everything(args.seed)
    manifest_path = args.manifest.resolve()
    all_entries = read_manifest(manifest_path)
    entries = read_manifest(manifest_path, training_only=True)
    cache = TeacherCache(args.cache_dir, manifest_path)
    if len(all_entries) != len(cache):
        raise ValueError("teacher cache count does not match manifest")
    if not entries:
        raise ValueError("manifest has no rows with training_inclusion=true")
    forbidden_sources = {"vcsl", "fivr", "vcdb", "synthetic_v2", "synthetic-v2"}
    invalid_sources = forbidden_sources.intersection(
        str(entry.metadata.get("source", "")).lower() for entry in entries
    )
    if invalid_sources:
        raise ValueError(f"evaluation sources in training manifest: {sorted(invalid_sources)}")
    if not args.allow_noncommercial_training_data:
        for entry in entries:
            if entry.metadata.get("commercial_use_allowed") is False:
                raise ValueError(
                    f"commercial-ineligible row is marked for training: "
                    f"{entry.identifier}; release models require --training-inclusion false"
                )
    hard_negative_map = None
    hard_negative_skipped = 0
    if args.hard_negatives:
        subset = entries[: args.max_images] if args.max_images else entries
        # Every preset sets max_images, so only a real truncation may skip pairs.
        hard_negative_map, hard_negative_skipped = load_hard_negatives(
            args.hard_negatives, subset, allow_missing=len(subset) < len(entries)
        )
        if not hard_negative_map:
            raise ValueError("no hard-negative pair falls inside the training rows")
    dataset = DistillationDataset(
        entries,
        cache,
        input_size=args.input_size,
        attacks=not args.no_attacks,
        max_images=args.max_images,
        hard_negatives=hard_negative_map,
    )
    device = select_torch_device(args.device)
    resume_payload = (
        torch.load(args.resume, map_location="cpu", weights_only=False) if args.resume else None
    )
    saved_config = resume_payload.get("config", {}) if resume_payload is not None else {}
    model = StudentDescriptor(
        args.backbone,
        pretrained=args.resume is None and args.init_checkpoint is None,
    )
    sample = torch.zeros((1, 3, args.input_size, args.input_size))
    init_config: dict = {}
    if args.init_checkpoint:
        init_config = load_init_weights(model, args.init_checkpoint, args)
    # Fine-tunes fold BatchNorm from the start weights' statistics: train-mode BN
    # would renormalize already-converged (or, from import_onnx.py, already
    # folded) weights, and the FP32 control then has the QAT run's architecture.
    bn_folded = bool(args.init_checkpoint) or bool(saved_config.get("bn_folded"))
    if bn_folded and not args.qat:
        fold_batch_norms(model, sample)
    qat_config = None
    if args.qat:
        qat_config = QatConfig(
            weight_range=args.qat_weight_range,
            observer_momentum=args.qat_observer_momentum,
            observer_freeze_step=args.qat_observer_freeze_step,
            quantize_conv_outputs=not args.qat_no_conv_outputs,
        )
        # Folds BN from the init checkpoint's converged statistics. On --resume the
        # fold only replays the structure; the state dict then supplies the values.
        prepare_qat(model, qat_config, sample)
        bn_folded = True
    model = model.to(device)
    ema = ModelEma(model, args.ema_decay) if args.ema_decay > 0.0 else None
    memory_bank = EmbeddingMemoryBank(args.memory_bank_size, EMBEDDING_DIMS, device)
    optimizer = torch.optim.AdamW(
        model.parameters(),
        lr=args.learning_rate,
        weight_decay=args.weight_decay,
    )
    config = {
        "backbone": args.backbone,
        "backbone_pretrained": True,
        "input_size": args.input_size,
        "output_dims": EMBEDDING_DIMS,
        "seed": args.seed,
        "preset": args.preset,
        # Names and content hash only: config.json and checkpoints may be shared,
        # and local paths must not leak.
        "teacher_cache": args.cache_dir.resolve().name,
        "manifest": manifest_path.name,
        "manifest_sha256": cache.metadata["manifest_sha256"],
        "max_images": args.max_images,
        "attacks": not args.no_attacks,
        "memory_bank_size": args.memory_bank_size,
        "loss": {
            "cosine_weight": args.cosine_weight,
            "mse_weight": args.mse_weight,
            "relational_weight": args.relational_weight,
            "temporal_weight": args.temporal_weight,
            "memory_bank_size": args.memory_bank_size,
        },
        "lr_schedule": args.lr_schedule,
        "learning_rate": args.learning_rate,
        "warmup_epochs": args.warmup_epochs if args.lr_schedule == "cosine" else 0.0,
        "min_lr": args.min_lr if args.lr_schedule == "cosine" else args.learning_rate,
        "ema_decay": args.ema_decay,
        "init_checkpoint": (
            checkpoint_name(args.init_checkpoint)
            if args.init_checkpoint
            else saved_config.get("init_checkpoint")  # --resume keeps the run's origin
        ),
        "init_imported_from_onnx": init_config.get("imported_from_onnx")
        or saved_config.get("init_imported_from_onnx"),
        "bn_folded": bn_folded,
        "qat": qat_config.to_dict() if qat_config is not None else None,
        "hard_negatives": (
            {
                "pairs_file": checkpoint_name(args.hard_negatives),
                "anchors": len(hard_negative_map),
                "pairs": sum(len(items) for items in hard_negative_map.values()),
                "skipped_outside_subset": hard_negative_skipped,
                "weight": args.hard_negative_weight,
                "margin": args.hard_negative_margin,
                "point_weight": args.hard_negative_point_weight,
            }
            if hard_negative_map is not None
            else None
        ),
    }
    start_epoch = 0
    start_batch = 0
    global_step = 0
    last_metrics: dict[str, float] = {}
    if resume_payload is not None:
        payload = resume_payload
        # Checked before load_state_dict, whose key mismatch would hide the cause.
        differing = resume_mismatches(saved_config, config)
        if differing:
            raise ValueError(
                f"resume checkpoint settings differ: {differing}; pass the run's "
                "original data, loss, --qat* and --hard-negative* options"
            )
        model.load_state_dict(payload["model"])
        optimizer.load_state_dict(to_cpu(payload["optimizer"]))
        if device.type != "cpu":
            for state in optimizer.state.values():
                for key, value in state.items():
                    if isinstance(value, torch.Tensor):
                        state[key] = value.to(device)
        start_epoch = int(payload["epoch"])
        start_batch = int(payload["batch_in_epoch"])
        global_step = int(payload["global_step"])
        last_metrics = payload.get("last_metrics", {})
        random.setstate(payload["rng_python"])
        np.random.set_state(payload["rng_numpy"])
        torch.set_rng_state(payload["rng_torch"])
        if payload.get("config", {}).get("backbone") != args.backbone:
            raise ValueError("resume checkpoint backbone differs")
        saved_bank_size = payload.get("config", {}).get("memory_bank_size")
        if saved_bank_size is not None and int(saved_bank_size) != args.memory_bank_size:
            raise ValueError(
                f"resume checkpoint memory-bank size is {saved_bank_size}, "
                f"not {args.memory_bank_size}"
            )
        if memory_bank.enabled:
            memory_bank.load_state_dict(payload.get("memory_bank"))
        if ema is not None:
            ema.load_state_dict(payload.get("ema"))
        print(
            json.dumps(
                {
                    "event": "resume",
                    "checkpoint": args.resume.name,
                    "epoch": start_epoch,
                    "batch": start_batch,
                    "global_step": global_step,
                }
            ),
            flush=True,
        )

    args.output_dir.mkdir(parents=True, exist_ok=True)
    config_path = args.output_dir / "config.json"
    config_path.write_text(json.dumps(config, indent=2), encoding="utf-8")
    if args.probe_batch:
        if memory_bank.enabled:
            bank_seed = torch.Generator()
            bank_seed.manual_seed(args.seed + 1)
            memory_bank.update(
                F.normalize(
                    torch.randn(
                        (memory_bank.capacity, EMBEDDING_DIMS),
                        generator=bank_seed,
                    ),
                    dim=1,
                ),
                F.normalize(
                    torch.randn(
                        (memory_bank.capacity, EMBEDDING_DIMS),
                        generator=bank_seed,
                    ),
                    dim=1,
                ),
            )
        report = probe_batch_sizes(
            model=model,
            device=device,
            input_size=args.input_size,
            max_batch=args.probe_max_batch,
            steps=args.probe_steps,
            seed=args.seed,
            memory_bank=memory_bank if memory_bank.enabled else None,
            hard_negative_margin=(
                args.hard_negative_margin if hard_negative_map is not None else None
            ),
        )
        report_path = args.output_dir / "batch-probe.json"
        report_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(json.dumps({"event": "batch-probe", **report}, indent=2), flush=True)
        return {
            "device": str(device),
            "probe": report,
            "checkpoint": None,
            "global_step": global_step,
        }
    started = time.perf_counter()
    steps_per_epoch = math.ceil(len(dataset) / args.batch_size)
    total_steps = args.epochs * steps_per_epoch
    warmup_steps = int(round(args.warmup_epochs * steps_per_epoch))
    if start_epoch >= args.epochs:
        save_checkpoint(
            args.output_dir / "checkpoint-latest.pt",
            model=model,
            optimizer=optimizer,
            epoch=start_epoch,
            batch_in_epoch=start_batch,
            global_step=global_step,
            config=config,
            last_metrics=last_metrics,
            memory_bank=memory_bank if memory_bank.enabled else None,
            ema_state=ema.state_dict() if ema is not None else None,
        )
    observers_done = qat_config is None or observers_frozen(model)
    for epoch in range(start_epoch, args.epochs):
        generator = torch.Generator()
        generator.manual_seed(args.seed + epoch)
        loader = DataLoader(
            dataset,
            batch_size=args.batch_size,
            shuffle=True,
            num_workers=args.num_workers,
            pin_memory=args.device == "cuda",
            worker_init_fn=worker_seed,
            generator=generator,
            persistent_workers=args.num_workers > 0,
            drop_last=False,
        )
        skip = start_batch if epoch == start_epoch else 0
        model.train()
        for batch_index, batch in enumerate(loader):
            if batch_index < skip:
                continue
            anchor = batch["anchor"].to(device, non_blocking=True)
            temporal = batch["temporal"].to(device, non_blocking=True)
            teacher = torch.cat(
                (
                    batch["teacher_anchor"].to(device),
                    batch["teacher_temporal"].to(device),
                ),
                dim=0,
            )
            student = torch.cat((model(anchor), model(temporal)), dim=0)
            loss, metrics = distillation_losses(
                student,
                teacher,
                temporal_valid=batch["temporal_valid"].to(device),
                temporal_start=anchor.shape[0],
                cosine_weight=args.cosine_weight,
                mse_weight=args.mse_weight,
                relational_weight=args.relational_weight,
                temporal_weight=args.temporal_weight,
                memory_bank=memory_bank if memory_bank.enabled else None,
            )
            if hard_negative_map is not None:
                student_negative = model(batch["negative"].to(device, non_blocking=True))
                hinge, negative_point, negative_metrics = hard_negative_loss(
                    student[: anchor.shape[0]],
                    student_negative,
                    batch["teacher_negative"].to(device),
                    batch["negative_valid"].to(device),
                    margin=args.hard_negative_margin,
                )
                loss = (
                    loss
                    + args.hard_negative_weight * hinge
                    + args.hard_negative_point_weight * negative_point
                )
                metrics = {**metrics, **negative_metrics, "loss": loss.detach()}
            current_lr = args.learning_rate
            if args.lr_schedule == "cosine":
                current_lr = scheduled_lr(
                    global_step, total_steps, warmup_steps, args.learning_rate, args.min_lr
                )
                for group in optimizer.param_groups:
                    group["lr"] = current_lr
            optimizer.zero_grad(set_to_none=True)
            loss.backward()
            nn.utils.clip_grad_norm_(model.parameters(), args.max_grad_norm)
            optimizer.step()
            if memory_bank.enabled:
                memory_bank.update(teacher, student.detach())
            global_step += 1
            if ema is not None:
                ema.update(model, global_step)
            last_metrics = metrics  # may hold device tensors until logged or saved
            if (
                not observers_done
                and global_step >= qat_config.observer_freeze_step
                and observers_ready(model)
            ):
                freeze_observers(model)
                observers_done = True
                print(
                    json.dumps({"event": "qat-observers-frozen", "global_step": global_step}),
                    flush=True,
                )
            if global_step % args.log_every == 0:
                metrics = last_metrics = host_metrics(metrics)
                extra = {"lr": round(current_lr, 8)} if args.lr_schedule == "cosine" else {}
                print(
                    json.dumps(
                        {
                            "event": "train-step",
                            "epoch": epoch + 1,
                            "batch": batch_index + 1,
                            "global_step": global_step,
                            "elapsed_sec": round(time.perf_counter() - started, 1),
                            **extra,
                            **{key: round(value, 6) for key, value in metrics.items()},
                        }
                    ),
                    flush=True,
                )
            if args.checkpoint_every > 0 and global_step % args.checkpoint_every == 0:
                save_checkpoint(
                    args.output_dir / "checkpoint-latest.pt",
                    model=model,
                    optimizer=optimizer,
                    epoch=epoch,
                    batch_in_epoch=batch_index + 1,
                    global_step=global_step,
                    config=config,
                    last_metrics=metrics,
                    memory_bank=memory_bank if memory_bank.enabled else None,
                    ema_state=ema.state_dict() if ema is not None else None,
                )
        save_checkpoint(
            args.output_dir / f"checkpoint-epoch-{epoch + 1:03d}.pt",
            model=model,
            optimizer=optimizer,
            epoch=epoch + 1,
            batch_in_epoch=0,
            global_step=global_step,
            config=config,
            last_metrics=last_metrics,
            memory_bank=memory_bank if memory_bank.enabled else None,
            ema_state=ema.state_dict() if ema is not None else None,
        )
        save_checkpoint(
            args.output_dir / "checkpoint-latest.pt",
            model=model,
            optimizer=optimizer,
            epoch=epoch + 1,
            batch_in_epoch=0,
            global_step=global_step,
            config=config,
            last_metrics=last_metrics,
            memory_bank=memory_bank if memory_bank.enabled else None,
            ema_state=ema.state_dict() if ema is not None else None,
        )
        if ema is not None:
            ema_path = args.output_dir / "checkpoint-ema.pt"
            ema_tmp = ema_path.with_suffix(".pt.tmp")
            torch.save(
                {
                    "format_version": 1,
                    "model": to_cpu(ema.state_dict()),
                    "epoch": epoch + 1,
                    "global_step": global_step,
                    "config": {**config, "ema_exported": True},
                    "last_metrics": host_metrics(last_metrics),
                },
                ema_tmp,
            )
            os.replace(ema_tmp, ema_path)
        start_batch = 0
    return {
        "checkpoint": str(args.output_dir / "checkpoint-latest.pt"),
        "device": str(device),
        "global_step": global_step,
        "elapsed_sec": round(time.perf_counter() - started, 3),
        "last_metrics": host_metrics(last_metrics),
    }


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--cache-dir", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--preset", choices=tuple(PRESETS), default="pilot")
    parser.add_argument("--backbone", choices=("small", "medium"), default="small")
    parser.add_argument("--input-size", type=int, default=224, choices=(224, 256, 288, 320))
    parser.add_argument("--device", choices=("auto", "cpu", "cuda", "directml"), default="auto")
    parser.add_argument("--seed", type=int, default=20261124)
    parser.add_argument("--resume", type=Path)
    parser.add_argument(
        "--init-checkpoint",
        type=Path,
        help="Start from these FP32 model weights only (new optimizer, epoch 0); "
        "use for QAT or hard-negative fine-tuning of an existing student.",
    )
    parser.add_argument(
        "--qat",
        action="store_true",
        help="Quantization-aware fine-tuning (fold BN, fake-quantize to the ORT QDQ grid).",
    )
    parser.add_argument("--qat-weight-range", choices=tuple(WEIGHT_QMAX), default="reduce")
    parser.add_argument("--qat-observer-momentum", type=float, default=0.01)
    parser.add_argument(
        "--qat-observer-freeze-step",
        type=int,
        default=2000,
        help="Global step after which activation ranges stop moving.",
    )
    parser.add_argument(
        "--qat-no-conv-outputs",
        action="store_true",
        help="Fake-quantize only Conv/Linear inputs, not conv outputs.",
    )
    parser.add_argument(
        "--hard-negatives",
        type=Path,
        help="JSONL from hard_negatives.py; adds the anchor/negative hinge term.",
    )
    parser.add_argument("--hard-negative-weight", type=float, default=0.25)
    parser.add_argument(
        "--hard-negative-margin",
        type=float,
        default=0.5,
        help="512-d student cosine above which a hard-negative pair is penalized.",
    )
    parser.add_argument("--hard-negative-point-weight", type=float, default=0.5)
    parser.add_argument("--no-attacks", action="store_true")
    parser.add_argument(
        "--memory-bank-size",
        type=int,
        default=8192,
        help="FIFO recent descriptor pairs; 0 preserves the in-batch-only loss.",
    )
    parser.add_argument("--no-memory-bank", action="store_true")
    parser.add_argument(
        "--probe-batch",
        action="store_true",
        help="Probe increasing training batch sizes and exit without training.",
    )
    parser.add_argument("--probe-max-batch", type=int, default=256)
    parser.add_argument("--probe-steps", type=int, default=3)
    parser.add_argument(
        "--allow-noncommercial-training-data",
        action="store_true",
        help="Explicit research-only override for NC rows; never use for a released model.",
    )
    parser.add_argument("--epochs", type=int)
    parser.add_argument("--max-images", type=int)
    parser.add_argument("--batch-size", type=int)
    parser.add_argument("--num-workers", type=int, default=2)
    parser.add_argument("--learning-rate", type=float, default=1e-3)
    parser.add_argument("--lr-schedule", choices=("none", "cosine"), default="none")
    parser.add_argument("--warmup-epochs", type=float, default=1.0)
    parser.add_argument("--min-lr", type=float, default=1e-5)
    parser.add_argument("--ema-decay", type=float, default=0.0)
    parser.add_argument("--weight-decay", type=float, default=1e-4)
    parser.add_argument("--cosine-weight", type=float, default=1.0)
    parser.add_argument("--mse-weight", type=float, default=0.1)
    parser.add_argument("--relational-weight", type=float, default=0.5)
    parser.add_argument("--temporal-weight", type=float, default=0.25)
    parser.add_argument("--max-grad-norm", type=float, default=5.0)
    parser.add_argument("--checkpoint-every", type=int, default=500)
    parser.add_argument("--log-every", type=int, default=10)
    args = parser.parse_args()
    preset = PRESETS[args.preset]
    for key, value in preset.items():
        if getattr(args, key) is None:
            setattr(args, key, value)
    if args.epochs < 1 or args.batch_size < 1 or args.input_size < 1:
        parser.error("epochs, batch size, and input size must be positive")
    if args.max_images is not None and args.max_images < 1:
        parser.error("max-images must be positive")
    if args.no_memory_bank:
        args.memory_bank_size = 0
    if args.memory_bank_size < 0:
        parser.error("memory-bank-size must be non-negative")
    if args.probe_max_batch < 1 or args.probe_steps < 1:
        parser.error("probe-max-batch and probe-steps must be positive")
    if args.init_checkpoint and args.resume:
        parser.error("use either --init-checkpoint (new run) or --resume (same run)")
    if args.qat and not (args.init_checkpoint or args.resume):
        parser.error("--qat fine-tunes a trained student; pass --init-checkpoint")
    if args.qat_observer_freeze_step < 0:
        parser.error("qat-observer-freeze-step must be non-negative")
    if not 0.0 < args.qat_observer_momentum <= 1.0:
        parser.error("qat-observer-momentum must be in (0, 1]")
    if not -1.0 <= args.hard_negative_margin <= 1.0:
        parser.error("hard-negative-margin is a cosine in [-1, 1]")
    if args.hard_negative_weight < 0 or args.hard_negative_point_weight < 0:
        parser.error("hard-negative weights must be non-negative")
    if args.warmup_epochs < 0:
        parser.error("warmup-epochs must be non-negative")
    if args.min_lr < 0 or args.min_lr > args.learning_rate:
        parser.error("min-lr must be in [0, learning-rate]")
    if not 0.0 <= args.ema_decay < 1.0:
        parser.error("ema-decay must be in [0, 1)")
    return args


def main() -> int:
    result = train(parse_args())
    print(json.dumps({"event": "complete", **result}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
