from __future__ import annotations

import logging
import math
import time
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Protocol

import httpx

from .errors import (
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)

logger = logging.getLogger(__name__)

_EMBED_PATH = "/api/embed"
_LIST_TIMEOUT_SECONDS = 10.0
_EXPECTED_DIMENSIONS = 768
_MAX_INPUTS = 32
_MAX_INPUT_CHARS = 8000


@dataclass(frozen=True, slots=True)
class EmbeddingIdentity:
    name: str
    model: str | None = None


@dataclass(frozen=True, slots=True)
class EmbeddingResult:
    vectors: tuple[tuple[float, ...], ...]
    model: str
    dimensions: int
    duration_ms: int


@dataclass(frozen=True, slots=True)
class OllamaEmbeddingConfig:
    base_url: str
    model: str = "nomic-embed-text"
    timeout_ms: int = 60_000


class EmbeddingProvider(Protocol):
    @property
    def identity(self) -> EmbeddingIdentity: ...

    @property
    def ready(self) -> bool: ...

    async def embed(self, texts: Sequence[str]) -> EmbeddingResult: ...


def _validate_texts(texts: Sequence[str]) -> list[str]:
    cleaned = [text for text in texts if isinstance(text, str) and text.strip()]
    if not cleaned:
        raise ProviderMalformedOutput("Embedding request must contain at least one non-empty text")
    if len(cleaned) > _MAX_INPUTS:
        raise ProviderMalformedOutput(f"Embedding request accepts at most {_MAX_INPUTS} inputs")
    for text in cleaned:
        if len(text) > _MAX_INPUT_CHARS:
            raise ProviderMalformedOutput(f"Embedding input exceeds {_MAX_INPUT_CHARS} characters")
    return cleaned


def _validate_vectors(vectors: object, expected: int) -> tuple[tuple[float, ...], ...]:
    if not isinstance(vectors, list) or not vectors:
        raise ProviderMalformedOutput("Embedding response must contain a non-empty vector list")
    checked: list[tuple[float, ...]] = []
    for vector in vectors:
        if not isinstance(vector, list) or len(vector) != expected:
            raise ProviderMalformedOutput(
                f"Embedding vector must have exactly {expected} dimensions"
            )
        values: list[float] = []
        for element in vector:
            if isinstance(element, bool) or not isinstance(element, (int, float)):
                raise ProviderMalformedOutput("Embedding vector elements must be numbers")
            value = float(element)
            if not math.isfinite(value):
                raise ProviderMalformedOutput("Embedding vector elements must be finite numbers")
            values.append(value)
        checked.append(tuple(values))
    return tuple(checked)


class OllamaEmbeddingProvider:
    """Local Ollama embedding provider. Never pulls, pushes, or calls cloud.

    Uses the native ``POST /api/embed`` endpoint against an explicitly
    configured, locally installed model. Any inference failure surfaces as a
    typed provider error — this provider never fabricates vectors.
    """

    def __init__(
        self,
        config: OllamaEmbeddingConfig,
        *,
        transport: httpx.AsyncBaseTransport | None = None,
    ) -> None:
        self._config = OllamaEmbeddingConfig(
            base_url=config.base_url.rstrip("/"),
            model=config.model.strip(),
            timeout_ms=config.timeout_ms,
        )
        if not self._config.model:
            raise ValueError("Ollama embedding model must not be empty")
        self._transport = transport
        self._ready = True
        self._identity = EmbeddingIdentity(name="ollama", model=self._config.model)

    @property
    def identity(self) -> EmbeddingIdentity:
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

    async def embed(self, texts: Sequence[str]) -> EmbeddingResult:
        cleaned = _validate_texts(texts)
        started = time.perf_counter()
        try:
            async with self._client(self._timeout_seconds) as client:
                response = await client.post(
                    _EMBED_PATH, json={"model": self._config.model, "input": cleaned}
                )
        except httpx.ConnectTimeout as exc:
            self._ready = False
            logger.warning(
                "ollama_embed_connect_timeout model=%s timeout_ms=%d",
                self._config.model,
                self._config.timeout_ms,
            )
            raise ProviderUnavailable(
                f"Cannot reach Ollama at {self._config.base_url} for embeddings "
                "(connection timed out). Is Ollama running?"
            ) from exc
        except httpx.TimeoutException as exc:
            logger.warning(
                "ollama_embed_timeout model=%s timeout_ms=%d inputs=%d",
                self._config.model,
                self._config.timeout_ms,
                len(cleaned),
            )
            raise ProviderTimeout(
                f"Ollama embedding timed out after {self._config.timeout_ms}ms "
                f"(model {self._config.model})."
            ) from exc
        except httpx.ConnectError as exc:
            self._ready = False
            logger.warning("ollama_embed_unreachable base_url=%s", self._config.base_url)
            raise ProviderUnavailable(
                f"Cannot reach Ollama at {self._config.base_url} for embeddings. Is Ollama running?"
            ) from exc
        except httpx.HTTPError as exc:
            self._ready = False
            raise ProviderUnavailable(
                f"Ollama embedding request failed ({type(exc).__name__})."
            ) from exc
        if response.status_code == 429:
            raise ProviderRateLimited("Ollama rate limited the embedding request")
        if response.status_code == 404:
            self._ready = False
            raise ProviderUnavailable(
                f"Ollama model '{self._config.model}' is not installed locally; "
                "refusing to download it."
            )
        if response.status_code >= 400:
            raise ProviderUnavailable(
                f"Ollama embedding failed with status {response.status_code}."
            )
        try:
            payload = response.json()
        except ValueError as exc:
            raise ProviderMalformedOutput("Ollama embedding response was not valid JSON") from exc
        if not isinstance(payload, dict):
            raise ProviderMalformedOutput("Ollama embedding response must be an object")
        vectors = _validate_vectors(payload.get("embeddings"), _EXPECTED_DIMENSIONS)
        if len(vectors) != len(cleaned):
            raise ProviderMalformedOutput("Ollama embedding count does not match the input count")
        self._ready = True
        duration_ms = max(0, int((time.perf_counter() - started) * 1000))
        logger.info(
            "ollama_embed_completed model=%s dimensions=%d inputs=%d duration_ms=%d",
            self._config.model,
            _EXPECTED_DIMENSIONS,
            len(cleaned),
            duration_ms,
        )
        return EmbeddingResult(
            vectors=vectors,
            model=self._config.model,
            dimensions=_EXPECTED_DIMENSIONS,
            duration_ms=duration_ms,
        )

    @property
    def _timeout_seconds(self) -> float:
        return self._config.timeout_ms / 1000


class FakeEmbeddingProvider:
    """Explicitly labeled deterministic vectors for unit tests only.

    Never used implicitly: construction requires the caller to opt in, and
    the identity advertises ``fake`` so any accidental production use is
    visible in logs and readiness output.
    """

    def __init__(self, dimensions: int = _EXPECTED_DIMENSIONS) -> None:
        self._identity = EmbeddingIdentity(name="fake", model=f"fake-{dimensions}d")
        self._dimensions = dimensions

    @property
    def identity(self) -> EmbeddingIdentity:
        return self._identity

    @property
    def ready(self) -> bool:
        return True

    async def embed(self, texts: Sequence[str]) -> EmbeddingResult:
        cleaned = _validate_texts(texts)
        vectors = tuple(
            tuple(
                float((hash((index, dim)) % 2000) - 1000) / 1000.0
                for dim in range(self._dimensions)
            )
            for index in range(len(cleaned))
        )
        return EmbeddingResult(
            vectors=vectors,
            model=self._identity.model or "fake",
            dimensions=self._dimensions,
            duration_ms=0,
        )


def build_embedding_provider(
    provider_name: str,
    *,
    base_url: str,
    model: str,
    timeout_ms: int,
) -> EmbeddingProvider:
    if provider_name == "ollama":
        return OllamaEmbeddingProvider(
            OllamaEmbeddingConfig(base_url=base_url, model=model, timeout_ms=timeout_ms)
        )
    if provider_name == "fake":
        return FakeEmbeddingProvider()
    raise ValueError(f"unsupported embedding provider: {provider_name}")


__all__ = [
    "EmbeddingIdentity",
    "EmbeddingProvider",
    "EmbeddingResult",
    "FakeEmbeddingProvider",
    "OllamaEmbeddingConfig",
    "OllamaEmbeddingProvider",
    "build_embedding_provider",
]
