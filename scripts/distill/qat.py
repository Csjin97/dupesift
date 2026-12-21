"""Quantization-aware fine-tuning helpers for the precise-scan student.

The deployment target is an ONNX Runtime QDQ model produced by
`onnxruntime.quantization.quantize_static` (U8 activations, S8 per-channel
symmetric weights). Training therefore simulates exactly that grid:

* BatchNorm is folded into the preceding convolution once, from the converged
  FP32 statistics, so the weights that are quantized during training are the
  weights ONNX Runtime will quantize.
* Weights use per-output-channel symmetric max-abs scales recomputed every
  step, the same rule as ORT's per-channel MinMax weight quantization.
* Activations (every Conv/Linear input, and every Conv output not followed by
  an activation) use asymmetric uint8 ranges tracked by an exponential moving
  min/max observer, frozen after a fixed number of steps. `export.py` writes these frozen ranges into ORT as
  tensor overrides so the deployed ranges equal the trained ranges.

The straight-through estimator of `torch.fake_quantize_*` is used throughout.
"""

from __future__ import annotations

from dataclasses import asdict, dataclass

import torch
from torch import nn
import torch.nn.functional as F


# ORT `get_qmin_qmax_for_qType` symmetric int8 ranges: full (-127, 127) and
# `reduce_range=True` (-64, 64). The reduced 7-bit range avoids u8s8
# `vpmaddubsw` saturation on AVX2 CPUs without VNNI, the measured-best PTQ format
# on the development PC (rejected-attempts 2026-12-06).
WEIGHT_QMAX = {"full": 127, "reduce": 64}
ACTIVATION_QMIN = 0
ACTIVATION_QMAX = 255


@dataclass(frozen=True)
class QatConfig:
    weight_range: str = "reduce"
    observer_momentum: float = 0.01
    observer_freeze_step: int = 2000
    quantize_conv_outputs: bool = True

    def __post_init__(self):
        if self.weight_range not in WEIGHT_QMAX:
            raise ValueError(f"unknown weight range: {self.weight_range}")
        if not 0.0 < self.observer_momentum <= 1.0:
            raise ValueError("observer momentum must be in (0, 1]")
        if self.observer_freeze_step < 0:
            raise ValueError("observer freeze step must be non-negative")

    @property
    def weight_qmax(self) -> int:
        return WEIGHT_QMAX[self.weight_range]

    def to_dict(self) -> dict:
        return asdict(self)

    @classmethod
    def from_dict(cls, value: dict) -> "QatConfig":
        return cls(**value)


class ActivationFakeQuant(nn.Module):
    """Asymmetric uint8 fake quantization with an EMA min/max observer."""

    def __init__(self, momentum: float):
        super().__init__()
        self.momentum = momentum
        self.register_buffer("min_val", torch.tensor(0.0))
        self.register_buffer("max_val", torch.tensor(0.0))
        self.register_buffer("initialized", torch.tensor(False))
        self.register_buffer("frozen", torch.tensor(False))
        # Python mirrors of the two flag buffers so forward() never syncs a GPU.
        self._initialized = False
        self._frozen = False

    def _load_from_state_dict(self, state_dict, prefix, *args, **kwargs):
        super()._load_from_state_dict(state_dict, prefix, *args, **kwargs)
        self._initialized = bool(self.initialized)
        self._frozen = bool(self.frozen)

    def freeze(self) -> None:
        self.frozen.fill_(True)
        self._frozen = True

    @property
    def is_initialized(self) -> bool:
        return self._initialized

    @property
    def is_frozen(self) -> bool:
        return self._frozen

    @torch.no_grad()
    def observe(self, value: torch.Tensor) -> None:
        low = value.detach().amin().float()
        high = value.detach().amax().float()
        if not self._initialized:
            self.min_val.copy_(low)
            self.max_val.copy_(high)
            self.initialized.fill_(True)
            self._initialized = True
            return
        self.min_val.lerp_(low, self.momentum)
        self.max_val.lerp_(high, self.momentum)

    def _qparam_tensors(self) -> tuple[torch.Tensor, torch.Tensor]:
        # ORT compute_scale_zp, asymmetric: include zero, scale = range / 255,
        # zero_point = round(qmin - rmin / scale); a degenerate range uses (1, 0).
        low = self.min_val.clamp(max=0.0)
        high = self.max_val.clamp(min=0.0)
        scale = (high - low) / float(ACTIVATION_QMAX - ACTIVATION_QMIN)
        degenerate = scale < torch.finfo(torch.float32).tiny
        scale = torch.where(degenerate, torch.ones_like(scale), scale)
        zero_point = torch.round(ACTIVATION_QMIN - low / scale)
        zero_point = torch.where(degenerate, torch.zeros_like(zero_point), zero_point)
        zero_point = zero_point.clamp(ACTIVATION_QMIN, ACTIVATION_QMAX)
        return scale.reshape(()), zero_point.to(torch.int32).reshape(())

    def qparams(self) -> tuple[float, int]:
        """Scale and zero point of the current range, as ORT would compute them."""
        scale, zero_point = self._qparam_tensors()
        return float(scale), int(zero_point)

    def forward(self, value: torch.Tensor) -> torch.Tensor:
        if self.training and not self._frozen:
            self.observe(value)
        if not self._initialized:
            return value
        scale, zero_point = self._qparam_tensors()
        return torch.fake_quantize_per_tensor_affine(
            value, scale, zero_point, ACTIVATION_QMIN, ACTIVATION_QMAX
        )


def weight_scale(weight: torch.Tensor, qmax: int) -> torch.Tensor:
    flat = weight.detach().reshape(weight.shape[0], -1)
    return (flat.abs().amax(dim=1) / float(qmax)).clamp_min(1e-12).float()


def fake_quantize_weight(weight: torch.Tensor, qmax: int) -> torch.Tensor:
    scale = weight_scale(weight, qmax)
    zero_point = torch.zeros(weight.shape[0], dtype=torch.int32, device=weight.device)
    return torch.fake_quantize_per_channel_affine(
        weight, scale, zero_point, 0, -qmax, qmax
    )


def fake_quantize_bias(
    bias: torch.Tensor | None,
    weight: torch.Tensor,
    qmax: int,
    input_source: "ActivationFakeQuant | None",
) -> torch.Tensor | None:
    """ORT stores the bias as int32 at scale input_scale * weight_scale[c]."""
    if bias is None or input_source is None or not input_source.is_initialized:
        return bias
    input_scale, _ = input_source._qparam_tensors()
    scale = input_scale * weight_scale(weight, qmax)
    rounded = torch.round(bias / scale) * scale
    return bias + (rounded - bias).detach()  # straight-through


class QatConv2d(nn.Module):
    def __init__(self, conv: nn.Conv2d, config: QatConfig, *, quantize_output: bool = True):
        super().__init__()
        self.conv = conv
        self.weight_qmax = config.weight_qmax
        self.input_quant = ActivationFakeQuant(config.observer_momentum)
        self.output_quant = (
            ActivationFakeQuant(config.observer_momentum)
            if config.quantize_conv_outputs and quantize_output
            else None
        )
        self.fake_quant_enabled = True

    def forward(self, value: torch.Tensor) -> torch.Tensor:
        if not self.fake_quant_enabled:
            return self.conv(value)
        weight = fake_quantize_weight(self.conv.weight, self.weight_qmax)
        if self.input_quant is not None:
            value = self.input_quant(value)
        bias = fake_quantize_bias(
            self.conv.bias, self.conv.weight, self.weight_qmax, input_quantizer(self)
        )
        output = self.conv._conv_forward(value, weight, bias)
        if self.output_quant is not None:
            output = self.output_quant(output)
        return output


class QatLinear(nn.Module):
    """ORT quantizes the Gemm output too (it feeds ReduceL2/Div, not a fused
    activation), so the projection output -- the embedding -- is simulated."""

    def __init__(self, linear: nn.Linear, config: QatConfig):
        super().__init__()
        self.linear = linear
        self.weight_qmax = config.weight_qmax
        self.input_quant = ActivationFakeQuant(config.observer_momentum)
        self.output_quant = ActivationFakeQuant(config.observer_momentum)
        self.fake_quant_enabled = True

    def forward(self, value: torch.Tensor) -> torch.Tensor:
        if not self.fake_quant_enabled:
            return self.linear(value)
        weight = fake_quantize_weight(self.linear.weight, self.weight_qmax)
        if self.input_quant is not None:
            # Observe first, as QatConv2d does: the bias grid must use this step's scale.
            value = self.input_quant(value)
        bias = fake_quantize_bias(
            self.linear.bias, self.linear.weight, self.weight_qmax, input_quantizer(self)
        )
        output = F.linear(value, weight, bias)
        return self.output_quant(output)


class QatPoolInput(nn.Module):
    """Quantizes the descriptor pool's input: the last conv's activated output,
    which ORT quantizes (as the GeM Clip output) but no following conv covers."""

    def __init__(self, pool: nn.Module, config: QatConfig):
        super().__init__()
        self.pool = pool
        self.input_quant = ActivationFakeQuant(config.observer_momentum)
        self.fake_quant_enabled = True

    def forward(self, value: torch.Tensor) -> torch.Tensor:
        if self.fake_quant_enabled:
            value = self.input_quant(value)
        return self.pool(value)


class FoldedNormAct(nn.Module):
    """What remains of a (timm) BatchNorm[Act]2d after folding: drop + act."""

    def __init__(self, drop: nn.Module | None = None, act: nn.Module | None = None):
        super().__init__()
        self.drop = drop if drop is not None else nn.Identity()
        self.act = act if act is not None else nn.Identity()

    def forward(self, value: torch.Tensor) -> torch.Tensor:
        return self.act(self.drop(value))


def _set_submodule(root: nn.Module, name: str, module: nn.Module) -> None:
    parent_name, _, child = name.rpartition(".")
    parent = root.get_submodule(parent_name) if parent_name else root
    setattr(parent, child, module)


def trace_layers(
    model: nn.Module, sample: torch.Tensor
) -> tuple[list[tuple[str, str]], set[str]]:
    """One eval-mode forward pass: (conv, bn) pairs and the executed layer names.

    A pair means the BN input is exactly the conv output. Tracing instead of
    relying on timm attribute names also skips layers the descriptor never
    runs (timm's `conv_head`/`norm_head`, used only by `forward_head`).
    """
    names = {module: name for name, module in model.named_modules()}
    produced: dict[int, str] = {}
    alive: list[torch.Tensor] = []  # keeps ids unique: a freed tensor's id can be reused
    pairs: list[tuple[str, str]] = []
    executed: set[str] = set()
    handles = []

    def after_layer(module, _inputs, output):
        executed.add(names[module])
        if isinstance(module, nn.Conv2d):
            produced[id(output)] = names[module]
            alive.append(output)

    def before_bn(module, inputs):
        executed.add(names[module])
        conv_name = produced.get(id(inputs[0]))
        if conv_name is not None:
            pairs.append((conv_name, names[module]))

    for module in model.modules():
        if isinstance(module, (nn.Conv2d, nn.Linear)):
            handles.append(module.register_forward_hook(after_layer))
        elif isinstance(module, (nn.modules.batchnorm._BatchNorm, FoldedNormAct)):
            # FoldedNormAct pairs keep an already-folded model's conv->activation
            # structure visible, so folding again is a no-op with the same result.
            handles.append(module.register_forward_pre_hook(before_bn))
    was_training = model.training
    model.eval()
    try:
        with torch.no_grad():
            model(sample)
    finally:
        for handle in handles:
            handle.remove()
        model.train(was_training)
    if len({bn for _, bn in pairs}) != len(pairs):
        raise RuntimeError("a BatchNorm consumed more than one conv output")
    return pairs, executed


def _has_activation(module: nn.Module | None) -> bool:
    return module is not None and not isinstance(module, nn.Identity)


@torch.no_grad()
def fold_batch_norms(model: nn.Module, sample: torch.Tensor) -> tuple[set[str], set[str]]:
    """Fold every executed conv->BN pair in place.

    Returns (executed layer names, convs whose folded BN applies an activation).
    BatchNorm layers the forward pass never reaches are left untouched.
    """
    pairs, executed = trace_layers(model, sample)
    activated: set[str] = set()
    for conv_name, bn_name in pairs:
        conv = model.get_submodule(conv_name)
        bn = model.get_submodule(bn_name)
        if isinstance(bn, FoldedNormAct):  # folded earlier (e.g. an FP32 fine-tune)
            if _has_activation(bn.act):
                activated.add(conv_name)
            continue
        if not bn.track_running_stats or bn.running_var is None:
            raise RuntimeError(f"{bn_name} has no running statistics to fold")
        std = torch.sqrt(bn.running_var + bn.eps)
        gamma = bn.weight if bn.affine else torch.ones_like(std)
        beta = bn.bias if bn.affine else torch.zeros_like(std)
        factor = gamma / std
        conv.weight.mul_(factor.reshape(-1, *([1] * (conv.weight.ndim - 1))))
        bias = conv.bias if conv.bias is not None else torch.zeros_like(std)
        folded_bias = beta + (bias - bn.running_mean) * factor
        conv.bias = nn.Parameter(folded_bias.detach().clone())
        if _has_activation(getattr(bn, "act", None)):
            activated.add(conv_name)
        _set_submodule(
            model,
            bn_name,
            FoldedNormAct(getattr(bn, "drop", None), getattr(bn, "act", None)),
        )
    unfolded = [
        name
        for name, module in model.named_modules()
        if isinstance(module, nn.modules.batchnorm._BatchNorm) and name in executed
    ]
    if unfolded:
        raise RuntimeError(f"executed BatchNorm layers not preceded by a conv: {unfolded}")
    return executed, activated


def prepare_qat(model: nn.Module, config: QatConfig, sample: torch.Tensor) -> nn.Module:
    """Fold BN, then wrap every executed Conv2d/Linear with fake quantization (in place).

    Unexecuted layers stay float: their observers would never see data, which
    would block the observer freeze and the ONNX node matching at export.

    A conv followed by an activation gets no output quantizer: ORT fuses the
    activation and quantizes only its output, which is the next layer's
    (quantized) input. Simulating the pre-activation tensor too would train
    against noise the deployed model does not have.
    """
    executed, activated = fold_batch_norms(model, sample)
    targets = [
        (name, module)
        for name, module in model.named_modules()
        if isinstance(module, (nn.Conv2d, nn.Linear)) and name in executed
    ]
    for name, module in targets:
        wrapper = (
            QatConv2d(module, config, quantize_output=name not in activated)
            if isinstance(module, nn.Conv2d)
            else QatLinear(module, config)
        )
        _set_submodule(model, name, wrapper)
    if isinstance(getattr(model, "pool", None), nn.Module):
        model.pool = QatPoolInput(model.pool, config)
    _quantize_at_producers(model, sample, config)
    return model


class QuantizedOutput(nn.Module):
    """Quantizes a module's output tensor once, for every consumer."""

    def __init__(self, module: nn.Module, config: QatConfig):
        super().__init__()
        self.module = module
        self.output_quant = ActivationFakeQuant(config.observer_momentum)
        self.fake_quant_enabled = True

    def forward(self, *args, **kwargs):
        output = self.module(*args, **kwargs)
        return self.output_quant(output) if self.fake_quant_enabled else output


def _is_pure_identity(module: nn.Module) -> bool:
    if isinstance(module, (nn.Identity, nn.Dropout)):
        return True
    if isinstance(module, FoldedNormAct):
        return _is_pure_identity(module.drop) and _is_pure_identity(module.act)
    return False


def input_quantizer(module: nn.Module) -> ActivationFakeQuant | None:
    """The quantizer that defines a QAT layer's input tensor (own or producer's)."""
    own = getattr(module, "input_quant", None)
    return own if own is not None else getattr(module, "_input_source", None)


def _quantize_at_producers(model: nn.Module, sample: torch.Tensor, config: QatConfig) -> None:
    """Quantize each conv input where it is produced, not inside the consumer.

    ORT emits one Q/DQ pair per tensor, so every consumer of a tensor -- the
    next conv *and* a residual Add -- sees the quantized value. A consumer-side
    input quantizer would leave the residual path float. For each conv input
    the outermost module that returned that exact tensor object is found in one
    forward pass; if the tensor is already a quantizer's output (a conv output
    quantizer) that quantizer is reused, otherwise the producer is wrapped in
    `QuantizedOutput`. Graph inputs keep the consumer-side quantizer.
    """
    names = {module: name for name, module in model.named_modules()}
    producers: dict[int, list[nn.Module]] = {}
    alive: list[torch.Tensor] = []  # keeps ids unique: a freed tensor's id can be reused
    consumers: list[tuple[QatConv2d, int]] = []
    handles = []

    def after(module, inputs, output):
        if not isinstance(output, torch.Tensor):
            return
        # A pure pass-through (nn.Identity, a folded BN without activation) did
        # not produce the tensor; recording it could place the wrapper inside a
        # block, after its residual shortcut was taken. An in-place activation
        # also returns its input object but changes the value, so it stays a
        # producer. An uninitialized quantizer passes its input through during
        # this trace but is still the source.
        if inputs and output is inputs[0] and _is_pure_identity(module):
            return
        producers.setdefault(id(output), []).append(module)  # inner modules first
        alive.append(output)

    def before(module, inputs):
        if module.input_quant is not None:
            consumers.append((module, id(inputs[0])))

    for module in model.modules():
        if module is model:
            continue
        handles.append(module.register_forward_hook(after))
        if isinstance(module, QatConv2d):
            handles.append(module.register_forward_pre_hook(before))
    was_training = model.training
    model.eval()
    try:
        with torch.no_grad():
            model(sample)
    finally:
        for handle in handles:
            handle.remove()
        model.train(was_training)

    # Consumer-side quantizers pass their input through during the trace and so
    # look like producers of the very tensor they consume; they are not.
    consumer_quantizers = {id(consumer.input_quant) for consumer, _ in consumers}
    wrapped: dict[nn.Module, QuantizedOutput] = {}
    for consumer, tensor_id in consumers:
        chain = [
            module
            for module in producers.get(tensor_id, [])
            if id(module) not in consumer_quantizers
        ]
        if not chain:
            continue  # graph input: keep the consumer-side quantizer
        source = next(
            (module for module in chain if isinstance(module, ActivationFakeQuant)), None
        )
        if source is None:
            outer = chain[-1]
            if outer not in wrapped:
                wrapped[outer] = QuantizedOutput(outer, config)
                _set_submodule(model, names[outer], wrapped[outer])
            source = wrapped[outer].output_quant
        consumer.input_quant = None
        # A plain attribute, not a submodule: the quantizer is owned by its producer.
        object.__setattr__(consumer, "_input_source", source)


def qat_modules(model: nn.Module) -> list[tuple[str, nn.Module]]:
    return [
        (name, module)
        for name, module in model.named_modules()
        if isinstance(module, (QatConv2d, QatLinear))
    ]


def activation_quantizers(model: nn.Module) -> list[ActivationFakeQuant]:
    return [module for module in model.modules() if isinstance(module, ActivationFakeQuant)]


def freeze_observers(model: nn.Module) -> None:
    for quantizer in activation_quantizers(model):
        quantizer.freeze()


def observers_frozen(model: nn.Module) -> bool:
    quantizers = activation_quantizers(model)
    return bool(quantizers) and all(quantizer.is_frozen for quantizer in quantizers)


def set_fake_quant(model: nn.Module, enabled: bool) -> None:
    for module in model.modules():
        if isinstance(module, (QatConv2d, QatLinear, QatPoolInput, QuantizedOutput)):
            module.fake_quant_enabled = enabled


def observers_ready(model: nn.Module) -> bool:
    return all(quantizer.is_initialized for quantizer in activation_quantizers(model))


def is_qat_model(model: nn.Module) -> bool:
    return bool(qat_modules(model))
