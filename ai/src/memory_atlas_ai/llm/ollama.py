from __future__ import annotations

import json
import logging
import time
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Any

import httpx

from .cloud import CloudFallbackConfig, cloud_unavailable_error
from .errors import (
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)
from .hardware import (
    MachineResources,
    assess_suitability,
    detect_machine_resources,
    parse_parameter_count,
)
from .messages import build_session_messages
from .provider import ProviderDraft, ProviderIdentity, ProviderRequest

logger = logging.getLogger(__name__)

_TAGS_PATH = "/api/tags"
_CHAT_PATH = "/api/chat"
_PULL_PATH = "/api/pull"
_LIST_TIMEOUT_SECONDS = 10.0
_NUM_CTX = 8192
_TEMPERATURE = 0.0


@dataclass(frozen=True, slots=True)
class OllamaProviderConfig:
    base_url: str
    model: str = ""
    fallback_model: str | None = None
    timeout_ms: int = 30_000


@dataclass(frozen=True, slots=True)
class OllamaModelInfo:
    name: str
    size_bytes: int | None
    parameter_size: str | None
    parameters: int | None
    quantization: str | None
    family: str | None
    context_length: int | None
    capabilities: tuple[str, ...] = ()

    @property
    def completion_capable(self) -> bool:
        if not self.capabilities:
            return True
        lowered = {capability.lower() for capability in self.capabilities}
        if "completion" in lowered:
            return True
        # Embedding-only models cannot generate topics.
        return "embedding" not in lowered

    @property
    def display_model(self) -> str:
        if self.quantization:
            return f"{self.name} ({self.quantization})"
        return self.name


@dataclass(frozen=True, slots=True)
class SelectedOllamaModel:
    info: OllamaModelInfo
    source: str  # "configured" | "fallback" | "auto"


def parse_tags_response(payload: object) -> list[OllamaModelInfo]:
    """Parse `GET /api/tags` into model descriptors, skipping malformed rows."""
    if not isinstance(payload, dict):
        return []
    raw_models = payload.get("models")
    if not isinstance(raw_models, list):
        return []
    parsed: list[OllamaModelInfo] = []
    for entry in raw_models:
        if not isinstance(entry, Mapping):
            continue
        name = entry.get("name")
        if not isinstance(name, str) or not name.strip():
            continue
        details = entry.get("details")
        details_map = details if isinstance(details, Mapping) else {}
        parameter_size = details_map.get("parameter_size")
        quantization = details_map.get("quantization_level")
        family = details_map.get("family")
        context_length = details_map.get("context_length")
        raw_capabilities = entry.get("capabilities")
        capabilities = (
            tuple(str(item) for item in raw_capabilities)
            if isinstance(raw_capabilities, list)
            else ()
        )
        size = entry.get("size")
        parsed.append(
            OllamaModelInfo(
                name=name.strip(),
                size_bytes=size if isinstance(size, int) else None,
                parameter_size=parameter_size if isinstance(parameter_size, str) else None,
                parameters=parse_parameter_count(
                    parameter_size if isinstance(parameter_size, str) else None
                ),
                quantization=quantization if isinstance(quantization, str) else None,
                family=family if isinstance(family, str) else None,
                context_length=context_length if isinstance(context_length, int) else None,
                capabilities=capabilities,
            )
        )
    return parsed


def select_ollama_model(
    models: Sequence[OllamaModelInfo],
    *,
    preferred: str = "",
    fallback: str | None = None,
    resources: MachineResources | None = None,
) -> SelectedOllamaModel:
    """Resolve which installed model to use without downloading anything.

    Order: explicitly configured model, then the configured fallback model,
    then hardware-aware auto-selection among completion-capable models.
    Embedding-only models are never eligible. Raises ProviderUnavailable
    with an actionable message when nothing is usable.
    """
    resolved = resources or MachineResources(None, None, None)
    by_name = {model.name: model for model in models}
    candidates = [model for model in models if model.completion_capable]

    wanted = preferred.strip()
    if wanted:
        match = by_name.get(wanted)
        if match is not None and match.completion_capable:
            return SelectedOllamaModel(info=match, source="configured")
        if match is None:
            logger.warning("ollama_preferred_model_missing name=%s", wanted)
        else:
            logger.warning("ollama_preferred_model_embedding_only name=%s", wanted)
        fallback_match = _usable_fallback(by_name, fallback)
        if fallback_match is not None:
            return SelectedOllamaModel(info=fallback_match, source="fallback")
        if match is None:
            raise ProviderUnavailable(
                f"Ollama model '{wanted}' is not installed locally (checked {_TAGS_PATH}). "
                "Install it explicitly, e.g. `ollama pull "
                f"{wanted}`. Automatic downloads are disabled."
            )
        raise ProviderUnavailable(
            f"Ollama model '{wanted}' is installed but is embedding-only and "
            "cannot generate session understanding. Configure a "
            "completion-capable model instead."
        )

    fallback_match = _usable_fallback(by_name, fallback)
    if fallback_match is not None:
        return SelectedOllamaModel(info=fallback_match, source="fallback")

    ranked = _rank_candidates(candidates, resolved)
    if not ranked:
        installed = ", ".join(sorted(by_name)) or "none"
        raise ProviderUnavailable(
            "No completion-capable Ollama model is installed locally "
            f"(installed: {installed}). Install one explicitly, e.g. "
            "`ollama pull llama3.2:3b`. Automatic downloads are disabled."
        )
    return SelectedOllamaModel(info=ranked[0], source="auto")


def _usable_fallback(
    by_name: Mapping[str, OllamaModelInfo],
    fallback: str | None,
) -> OllamaModelInfo | None:
    fallback_name = (fallback or "").strip()
    if not fallback_name:
        return None
    match = by_name.get(fallback_name)
    if match is not None and match.completion_capable:
        return match
    logger.warning(
        "ollama_fallback_model_unusable name=%s",
        fallback_name,
    )
    return None


def _rank_candidates(
    candidates: Sequence[OllamaModelInfo],
    resources: MachineResources,
) -> list[OllamaModelInfo]:
    """Hardware-aware ranking: full-VRAM fit first, then CPU offload.

    Within the GPU tier larger models rank first (better quality while still
    reliable); within the CPU tier smaller footprints rank first (faster).
    Unsuitable models are excluded, never silently included.
    """
    gpu: list[tuple[int, OllamaModelInfo]] = []
    cpu: list[tuple[int, OllamaModelInfo]] = []
    for model in candidates:
        suitability = assess_suitability(
            parameters=model.parameters,
            quantization=model.quantization,
            context_length=model.context_length,
            total_ram_bytes=resources.total_ram_bytes,
            total_vram_bytes=resources.total_vram_bytes,
        )
        if suitability.tier == "gpu":
            gpu.append((model.parameters or 0, model))
        elif suitability.tier == "cpu":
            cpu.append((suitability.estimated_bytes or 0, model))
        else:
            logger.debug(
                "ollama_model_unsuitable name=%s reason=%s",
                model.name,
                suitability.reason,
            )
    gpu.sort(key=lambda item: item[0], reverse=True)
    cpu.sort(key=lambda item: item[0])
    return [model for _, model in gpu] + [model for _, model in cpu]


class OllamaUnderstandingProvider:
    """Local Ollama chat-model provider. Never pulls, pushes, or calls cloud."""

    def __init__(
        self,
        config: OllamaProviderConfig,
        cloud: CloudFallbackConfig | None = None,
        *,
        transport: httpx.AsyncBaseTransport | None = None,
        resources: MachineResources | None = None,
    ) -> None:
        self._config = OllamaProviderConfig(
            base_url=config.base_url.rstrip("/"),
            model=config.model.strip(),
            fallback_model=config.fallback_model.strip() if config.fallback_model else None,
            timeout_ms=config.timeout_ms,
        )
        self._cloud = cloud or CloudFallbackConfig()
        self._transport = transport
        self._resources = resources
        self._ready = True
        self._resolved_model: str | None = self._config.model or None
        self._identity = ProviderIdentity(name="ollama", model=self._resolved_model)

    @property
    def identity(self) -> ProviderIdentity:
        return self._identity

    @property
    def ready(self) -> bool:
        return self._ready

    def _client(self, timeout_seconds: float) -> httpx.AsyncClient:
        return httpx.AsyncClient(
            base_url=self._config.base_url,
            timeout=httpx.Timeout(timeout_seconds),
            transport=self._transport,
        )

    async def _list_models(self) -> list[OllamaModelInfo]:
        try:
            async with self._client(min(_LIST_TIMEOUT_SECONDS, self._timeout_seconds)) as client:
                response = await client.get(_TAGS_PATH)
        except httpx.TimeoutException as exc:
            self._ready = False
            raise ProviderUnavailable(
                f"Ollama server at {self._config.base_url} did not respond "
                f"({_TAGS_PATH} timed out). Is Ollama running?"
            ) from exc
        except httpx.ConnectError as exc:
            self._ready = False
            raise ProviderUnavailable(
                f"Cannot reach Ollama at {self._config.base_url} "
                f"({_TAGS_PATH} connection failed). Is Ollama running?"
            ) from exc
        except httpx.HTTPError as exc:
            self._ready = False
            raise ProviderUnavailable(
                f"Ollama model listing failed ({type(exc).__name__})."
            ) from exc
        if response.status_code == 429:
            raise ProviderRateLimited("Ollama rate limited the model listing request")
        if response.status_code >= 400:
            self._ready = False
            raise ProviderUnavailable(
                f"Ollama model listing failed with status {response.status_code}."
            )
        try:
            payload = response.json()
        except ValueError as exc:
            raise ProviderMalformedOutput("Ollama model listing was not valid JSON") from exc
        return parse_tags_response(payload)

    async def propose(self, request: ProviderRequest) -> ProviderDraft:
        from ..nodes.redact import redact_text

        started = time.perf_counter()
        models = await self._list_models()
        resources = self._resources or detect_machine_resources()
        try:
            selected = select_ollama_model(
                models,
                preferred=self._config.model,
                fallback=self._config.fallback_model,
                resources=resources,
            )
        except ProviderUnavailable as exc:
            # Server-side only: the public API keeps a sanitized message while
            # the operator gets the actionable reason (model names and install
            # hints only — never session content or secrets).
            logger.warning("ollama_model_unavailable reason=%s", exc)
            raise cloud_unavailable_error(self._cloud, reason=str(exc)) from exc

        self._resolved_model = selected.info.name
        self._identity = ProviderIdentity(name="ollama", model=selected.info.display_model)
        logger.info(
            "ollama_model_selected model=%s source=%s quantization=%s",
            selected.info.name,
            selected.source,
            selected.info.quantization or "unknown",
        )

        messages = build_session_messages(request)
        # Defense in depth: the graph redacts before calling, but never trust
        # upstream alone — confirm no obvious secret material is sent.
        redacted_messages: list[dict[str, str]] = []
        for message in messages:
            cleaned, _ = redact_text(message["content"])
            redacted_messages.append({"role": message["role"], "content": cleaned})
        payload: dict[str, Any] = {
            "model": selected.info.name,
            "messages": redacted_messages,
            "format": "json",
            "stream": False,
            "options": {
                "temperature": _TEMPERATURE,
                "num_ctx": _num_ctx(selected.info.context_length),
            },
        }
        try:
            async with self._client(self._timeout_seconds) as client:
                response = await client.post(_CHAT_PATH, json=payload)
        except httpx.TimeoutException as exc:
            logger.warning(
                "ollama_inference_timeout model=%s timeout_ms=%d",
                selected.info.name,
                self._config.timeout_ms,
            )
            raise ProviderTimeout(
                f"Ollama inference timed out after {self._config.timeout_ms}ms "
                f"(model {selected.info.name})."
            ) from exc
        except httpx.ConnectError as exc:
            self._ready = False
            logger.warning("ollama_connection_lost base_url=%s", self._config.base_url)
            raise ProviderUnavailable(
                f"Lost connection to Ollama at {self._config.base_url} during inference."
            ) from exc
        except httpx.HTTPError as exc:
            self._ready = False
            raise ProviderUnavailable(f"Ollama inference failed ({type(exc).__name__}).") from exc

        if response.status_code == 429:
            raise ProviderRateLimited("Ollama rate limited the inference request")
        if response.status_code == 404:
            logger.warning("ollama_model_missing_at_inference model=%s", selected.info.name)
            raise cloud_unavailable_error(
                self._cloud,
                reason=(
                    f"model '{selected.info.name}' was listed but Ollama reports "
                    "it missing at inference time; refusing to download it."
                ),
            )
        if response.status_code >= 400:
            raise ProviderUnavailable(
                f"Ollama inference failed with status {response.status_code}."
            )
        content = _extract_content(response)
        self._ready = True
        duration_ms = max(0, int((time.perf_counter() - started) * 1000))
        logger.info(
            "ollama_inference_completed model=%s quantization=%s duration_ms=%d",
            selected.info.name,
            selected.info.quantization or "unknown",
            duration_ms,
        )
        return ProviderDraft(
            topics_json=content,
            model=selected.info.display_model,
            duration_ms=duration_ms,
        )

    @property
    def _timeout_seconds(self) -> float:
        return self._config.timeout_ms / 1000


def _num_ctx(model_ctx: int | None) -> int:
    if model_ctx is not None and model_ctx > 0:
        return min(model_ctx, _NUM_CTX)
    return _NUM_CTX


def _extract_content(response: httpx.Response) -> str:
    try:
        payload = response.json()
    except ValueError as exc:
        raise ProviderMalformedOutput("Ollama inference response was not valid JSON") from exc
    if not isinstance(payload, dict):
        raise ProviderMalformedOutput("Ollama inference response must be an object")
    message = payload.get("message")
    if not isinstance(message, dict):
        raise ProviderMalformedOutput("Ollama inference response has no message object")
    content = message.get("content")
    if not isinstance(content, str) or not content.strip():
        raise ProviderMalformedOutput("Ollama inference response has no message content")
    try:
        parsed = json.loads(content)
    except json.JSONDecodeError as exc:
        raise ProviderMalformedOutput("Ollama model output was not valid JSON") from exc
    if not isinstance(parsed, dict) or not isinstance(parsed.get("topics"), list):
        raise ProviderMalformedOutput("Ollama model output must contain a topics array")
    return content


def build_ollama_config(
    *,
    base_url: str,
    model: str,
    fallback_model: str | None,
    timeout_ms: int,
) -> OllamaProviderConfig:
    return OllamaProviderConfig(
        base_url=base_url,
        model=model,
        fallback_model=fallback_model,
        timeout_ms=timeout_ms,
    )


__all__ = [
    "OllamaModelInfo",
    "OllamaProviderConfig",
    "OllamaUnderstandingProvider",
    "SelectedOllamaModel",
    "build_ollama_config",
    "build_session_messages",
    "parse_tags_response",
    "select_ollama_model",
]
