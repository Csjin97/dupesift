"""MobileNetV4 students that emit the teacher's 512-dimensional descriptor."""

from __future__ import annotations

from pathlib import Path

import torch
from torch import nn
import torch.nn.functional as F
import timm


BACKBONES = {
    "small": "mobilenetv4_conv_small.e2400_r224_in1k",
    "medium": "mobilenetv4_conv_medium.e500_r256_in1k",
    "mobilenetv4_conv_small": "mobilenetv4_conv_small.e2400_r224_in1k",
    "mobilenetv4_conv_medium": "mobilenetv4_conv_medium.e500_r256_in1k",
}


class GeMPool(nn.Module):
    def __init__(self, power: float = 3.0):
        super().__init__()
        self.power = power

    def forward(self, value: torch.Tensor) -> torch.Tensor:
        return (
            value.clamp_min(1e-6)
            .pow(self.power)
            .mean(dim=(2, 3))
            .pow(1.0 / self.power)
        )


class StudentDescriptor(nn.Module):
    def __init__(
        self,
        backbone: str,
        *,
        pretrained: bool = True,
        output_dims: int = 512,
        gem_power: float = 3.0,
    ):
        super().__init__()
        self.backbone_name = BACKBONES.get(backbone, backbone)
        self.output_dims = output_dims
        self.backbone = timm.create_model(
            self.backbone_name, pretrained=pretrained, num_classes=0
        )
        self.pool = GeMPool(gem_power)
        self.project = nn.Linear(self.backbone.num_features, output_dims)

    def forward(self, value: torch.Tensor) -> torch.Tensor:
        features = self.backbone.forward_features(value)
        if features.ndim != 4:
            raise RuntimeError(
                f"expected NCHW features, got {tuple(features.shape)}"
            )
        return F.normalize(self.project(self.pool(features)), dim=1, eps=1e-7)


def select_torch_device(name: str):
    if name == "auto":
        if torch.cuda.is_available():
            return torch.device("cuda")
        try:
            import torch_directml

            return torch_directml.device()
        except ImportError:
            return torch.device("cpu")
    if name == "cuda":
        if not torch.cuda.is_available():
            raise RuntimeError("CUDA was requested but torch.cuda is unavailable")
        return torch.device("cuda")
    if name == "directml":
        try:
            import torch_directml
        except ImportError as error:
            raise RuntimeError(
                "DirectML was requested; install requirements-directml.txt"
            ) from error
        return torch_directml.device()
    if name == "cpu":
        return torch.device("cpu")
    raise ValueError(f"unsupported torch device: {name}")


def build_checkpoint_architecture(config: dict) -> nn.Module:
    """An untrained model with the module structure a checkpoint's state dict has.

    QAT checkpoints have BatchNorm folded and Conv/Linear wrapped, so the same
    structural transform is replayed before `load_state_dict` (the folded values
    themselves come from the state dict).
    """
    model = StudentDescriptor(
        config.get("backbone", "small"),
        pretrained=False,
        output_dims=int(config.get("output_dims", 512)),
    )
    qat_config = config.get("qat")
    size = int(config.get("input_size", 224))
    if qat_config:
        from qat import QatConfig, prepare_qat

        prepare_qat(model, QatConfig.from_dict(qat_config), torch.zeros((1, 3, size, size)))
    elif config.get("bn_folded"):  # FP32 fine-tune: BatchNorm folded at its start
        from qat import fold_batch_norms

        fold_batch_norms(model, torch.zeros((1, 3, size, size)))
    return model


def load_checkpoint_model(checkpoint: Path, *, device: torch.device):
    payload = torch.load(checkpoint, map_location="cpu", weights_only=False)
    model = build_checkpoint_architecture(payload.get("config", {}))
    model.load_state_dict(payload["model"])
    return model.to(device).eval(), payload
