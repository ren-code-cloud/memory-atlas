from __future__ import annotations

import ctypes
import logging
import re
import subprocess
from dataclasses import dataclass

logger = logging.getLogger(__name__)

_GB = 1024**3
_MB = 1024**2

# Fraction of dedicated VRAM we are willing to fill with a fully offloaded
# model. The remainder covers the KV-cache growth, the context window, and
# the desktop compositor / driver. A model whose file size merely fits under
# total VRAM is NOT assumed to run reliably; see suitability tiers below.
_VRAM_FILL_RATIO = 0.85
# Fraction of system RAM a CPU-offloaded model may occupy before it is
# considered unsuitable (the OS, the worker, and Ollama itself need room).
_RAM_FILL_RATIO = 0.50
# Conservative per-token KV-cache + activation overhead used when the exact
# architecture is unknown. Order-of-magnitude estimate, not an accounting.
_CTX_OVERHEAD_BYTES_PER_TOKEN = 128 * 1024
_BASE_RUNTIME_OVERHEAD_BYTES = 512 * _MB

_QUANT_BITS: dict[str, float] = {
    "F32": 32.0,
    "F16": 16.0,
    "BF16": 16.0,
    "Q8_0": 8.5,
    "Q6_K": 6.6,
    "Q5_K_M": 5.5,
    "Q5_0": 5.5,
    "Q4_K_M": 4.8,
    "Q4_K_S": 4.6,
    "Q4_0": 4.5,
    "Q3_K_M": 3.9,
    "Q3_K_S": 3.5,
    "Q2_K": 2.8,
}
# Fallback assumed bits/weight when the quantization is unknown. Deliberately
# pessimistic so unknown models are ranked as larger, never as smaller.
_UNKNOWN_QUANT_BITS = 8.0

_PARAMETER_PATTERN = re.compile(r"^\s*(\d+(?:\.\d+)?)\s*([KMBT])\s*$", re.IGNORECASE)
_PARAMETER_MULTIPLIER = {"K": 1_000, "M": 1_000_000, "B": 1_000_000_000, "T": 1_000_000_000_000}


@dataclass(frozen=True, slots=True)
class MachineResources:
    total_ram_bytes: int | None
    total_vram_bytes: int | None
    free_vram_bytes: int | None
    gpu_names: tuple[str, ...] = ()


@dataclass(frozen=True, slots=True)
class ModelSuitability:
    tier: str  # "gpu" | "cpu" | "unsuitable"
    fits_vram: bool
    estimated_bytes: int | None
    reason: str


def parse_parameter_count(raw: str | None) -> int | None:
    """Parse Ollama `parameter_size` strings like "8.0B", "3.2B", "137M"."""
    if raw is None:
        return None
    match = _PARAMETER_PATTERN.match(raw)
    if match is None:
        return None
    try:
        return int(float(match.group(1)) * _PARAMETER_MULTIPLIER[match.group(2).upper()])
    except (ValueError, OverflowError):
        return None


def quant_bits_per_weight(quantization: str | None) -> float:
    """Approximate bits per weight for a GGUF quantization label."""
    if quantization is None:
        return _UNKNOWN_QUANT_BITS
    label = quantization.strip().upper()
    if label in _QUANT_BITS:
        return _QUANT_BITS[label]
    for prefix in ("IQ", "TQ", "MXFP", "Q"):
        if label.startswith(prefix):
            return _UNKNOWN_QUANT_BITS
    return _UNKNOWN_QUANT_BITS


def estimate_footprint_bytes(
    parameters: int | None,
    quantization: str | None,
    context_length: int | None,
) -> int | None:
    """Conservative resident-memory estimate for a model.

    Weights plus a fixed runtime overhead plus per-token context overhead.
    Unknown parameter counts yield None (cannot judge suitability).
    """
    if parameters is None:
        return None
    weights = int(parameters * quant_bits_per_weight(quantization) / 8)
    context_tokens = context_length if context_length and context_length > 0 else 4096
    return weights + _BASE_RUNTIME_OVERHEAD_BYTES + context_tokens * _CTX_OVERHEAD_BYTES_PER_TOKEN


def assess_suitability(
    *,
    parameters: int | None,
    quantization: str | None,
    context_length: int | None,
    total_ram_bytes: int | None,
    total_vram_bytes: int | None,
) -> ModelSuitability:
    """Rank a model into gpu / cpu / unsuitable tiers.

    A model only qualifies for the "gpu" tier when its conservative estimate
    fits inside the usable VRAM budget (not merely under total VRAM).
    """
    estimated = estimate_footprint_bytes(parameters, quantization, context_length)
    if estimated is None:
        return ModelSuitability(
            tier="unsuitable",
            fits_vram=False,
            estimated_bytes=None,
            reason="unknown parameter count; cannot judge hardware fit",
        )
    if total_vram_bytes:
        budget = int(total_vram_bytes * _VRAM_FILL_RATIO)
        if estimated <= budget:
            return ModelSuitability(
                tier="gpu",
                fits_vram=True,
                estimated_bytes=estimated,
                reason=(
                    f"estimated {estimated // _MB}MiB fits the usable VRAM budget "
                    f"of {budget // _MB}MiB"
                ),
            )
    if total_ram_bytes and estimated <= int(total_ram_bytes * _RAM_FILL_RATIO):
        detail = "VRAM budget unknown or exceeded; " if total_vram_bytes else ""
        return ModelSuitability(
            tier="cpu",
            fits_vram=False,
            estimated_bytes=estimated,
            reason=(
                f"{detail}estimated {estimated // _MB}MiB fits system RAM for CPU offload (slower)"
            ),
        )
    if total_ram_bytes is None and total_vram_bytes is None:
        return ModelSuitability(
            tier="cpu",
            fits_vram=False,
            estimated_bytes=estimated,
            reason="hardware budget unknown; candidate for CPU offload, verify manually",
        )
    return ModelSuitability(
        tier="unsuitable",
        fits_vram=False,
        estimated_bytes=estimated,
        reason=f"estimated {estimated // _MB}MiB exceeds usable VRAM and RAM budgets",
    )


def detect_machine_resources() -> MachineResources:
    """Best-effort hardware detection. Never raises; unknowns become None."""
    return MachineResources(
        total_ram_bytes=_detect_total_ram(),
        total_vram_bytes=_detect_vram()[0],
        free_vram_bytes=_detect_vram()[1],
        gpu_names=_detect_gpu_names(),
    )


def _detect_total_ram() -> int | None:
    try:
        import platform

        system = platform.system()
        if system == "Windows":
            return _windows_total_ram()
        if system == "Linux":
            return _linux_total_ram()
        if system == "Darwin":
            return _macos_total_ram()
    except Exception as exc:
        logger.debug("ram detection failed: %s", type(exc).__name__)
    return None


def _windows_total_ram() -> int | None:
    class MemoryStatus(ctypes.Structure):
        _fields_ = [
            ("dwLength", ctypes.c_ulong),
            ("dwMemoryLoad", ctypes.c_ulong),
            ("ullTotalPhys", ctypes.c_ulonglong),
            ("ullAvailPhys", ctypes.c_ulonglong),
            ("ullTotalPageFile", ctypes.c_ulonglong),
            ("ullAvailPageFile", ctypes.c_ulonglong),
            ("ullTotalVirtual", ctypes.c_ulonglong),
            ("ullAvailVirtual", ctypes.c_ulonglong),
            ("ullAvailExtendedVirtual", ctypes.c_ulonglong),
        ]

    status = MemoryStatus()
    status.dwLength = ctypes.sizeof(MemoryStatus)
    kernel32 = ctypes.windll.kernel32
    if not kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        return None
    total = int(status.ullTotalPhys)
    return total or None


def _linux_total_ram() -> int | None:
    try:
        with open("/proc/meminfo", encoding="utf-8") as handle:
            for line in handle:
                if line.startswith("MemTotal:"):
                    parts = line.split()
                    return int(parts[1]) * 1024
    except (OSError, ValueError, IndexError):
        return None
    return None


def _macos_total_ram() -> int | None:
    try:
        completed = subprocess.run(
            ["sysctl", "-n", "hw.memsize"],
            capture_output=True,
            text=True,
            timeout=5,
            check=False,
        )
        if completed.returncode == 0:
            total = int(completed.stdout.strip())
            return total or None
    except (OSError, ValueError, subprocess.SubprocessError):
        return None
    return None


def _detect_vram() -> tuple[int | None, int | None]:
    try:
        completed = subprocess.run(
            ["nvidia-smi", "--query-gpu=memory.total,memory.free", "--format=csv,noheader,nounits"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None, None
    if completed.returncode != 0 or not completed.stdout.strip():
        return None, None
    try:
        totals: list[int] = []
        frees: list[int] = []
        for line in completed.stdout.strip().splitlines():
            cells = [cell.strip() for cell in line.split(",")]
            if len(cells) >= 2:
                totals.append(int(float(cells[0])) * _MB)
                frees.append(int(float(cells[1])) * _MB)
        if not totals:
            return None, None
        return max(totals), max(frees)
    except ValueError:
        return None, None


def _detect_gpu_names() -> tuple[str, ...]:
    try:
        completed = subprocess.run(
            ["nvidia-smi", "--query-gpu=name", "--format=csv,noheader"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return ()
    if completed.returncode != 0:
        return ()
    return tuple(line.strip() for line in completed.stdout.strip().splitlines() if line.strip())
