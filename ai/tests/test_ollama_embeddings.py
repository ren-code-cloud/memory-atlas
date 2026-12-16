from __future__ import annotations

import math
import os
import time

import httpx
import pytest
from httpx import ASGITransport, AsyncClient
from pydantic import SecretStr

from memory_atlas_ai.api.app import create_app
from memory_atlas_ai.config import Settings
from memory_atlas_ai.llm.embeddings import (
    FakeEmbeddingProvider,
    OllamaEmbeddingConfig,
    OllamaEmbeddingProvider,
    build_embedding_provider,
)
from memory_atlas_ai.llm.errors import (
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)

_LIVE = os.environ.get("MEMORY_ATLAS_LIVE_OLLAMA") == "1"
needs_live = pytest.mark.skipif(
    not _LIVE, reason="live Ollama test (set MEMORY_ATLAS_LIVE_OLLAMA=1)"
)

_MODEL = "nomic-embed-text:latest"
_BASE = "http://127.0.0.1:11434"


def _vector(dimensions: int = 768, value: float = 0.01) -> list[float]:
    return [value + index * 1e-6 for index in range(dimensions)]


def _ok_transport(vectors: list[object] | None = None) -> httpx.MockTransport:
    payload = {"embeddings": vectors if vectors is not None else [_vector(), _vector()]}

    def handler(request: httpx.Request) -> httpx.Response:
        assert request.url.path == "/api/embed"
        assert request.method == "POST"
        assert request.headers["content-type"] == "application/json"
        return httpx.Response(200, json=payload)

    return httpx.MockTransport(handler)


def _provider() -> OllamaEmbeddingProvider:
    return OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL, timeout_ms=5000),
        transport=_ok_transport(),
    )


# --- unit: configuration and selection -------------------------------------


def test_unit_empty_model_rejected() -> None:
    with pytest.raises(ValueError):
        OllamaEmbeddingProvider(OllamaEmbeddingConfig(base_url=_BASE, model="  "))


def test_unit_builder_names() -> None:
    assert (
        build_embedding_provider(
            "ollama", base_url=_BASE, model=_MODEL, timeout_ms=1000
        ).identity.name
        == "ollama"
    )
    assert (
        build_embedding_provider(
            "fake", base_url=_BASE, model=_MODEL, timeout_ms=1000
        ).identity.name
        == "fake"
    )
    with pytest.raises(ValueError):
        build_embedding_provider("bogus", base_url=_BASE, model=_MODEL, timeout_ms=1000)


def test_unit_settings_defaults_are_local_first() -> None:
    settings = Settings(
        environment="test",
        internal_token=SecretStr("test-token"),
    )
    assert settings.embedding_provider == "ollama"
    assert settings.ollama_embedding_model == "nomic-embed-text"
    assert settings.ollama_base_url == "http://127.0.0.1:11434"


# --- unit: request/response handling (mocked transport) ---------------------


async def test_unit_embed_returns_validated_vectors() -> None:
    provider = _provider()
    result = await provider.embed(["hello world", "second input"])
    assert result.dimensions == 768
    assert result.model == _MODEL
    assert len(result.vectors) == 2
    assert all(len(vector) == 768 for vector in result.vectors)
    assert provider.ready is True


async def test_unit_empty_input_rejected() -> None:
    provider = _provider()
    with pytest.raises(ProviderMalformedOutput):
        await provider.embed([])
    with pytest.raises(ProviderMalformedOutput):
        await provider.embed(["   "])


async def test_unit_dimension_mismatch_rejected() -> None:
    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=_ok_transport([_vector(767)]),
    )
    with pytest.raises(ProviderMalformedOutput):
        await provider.embed(["hello"])


async def test_unit_non_finite_rejected() -> None:
    raw_vector = ", ".join(["0.01"] * 767 + ["NaN"])

    def handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(200, text='{"embeddings": [[' + raw_vector + "]]}")

    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderMalformedOutput):
        await provider.embed(["hello"])


async def test_unit_non_numeric_rejected() -> None:
    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=_ok_transport([["not-a-number"] * 768]),
    )
    with pytest.raises(ProviderMalformedOutput):
        await provider.embed(["hello"])


async def test_unit_count_mismatch_rejected() -> None:
    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=_ok_transport([_vector()]),
    )
    with pytest.raises(ProviderMalformedOutput):
        await provider.embed(["one", "two"])


async def test_unit_malformed_json_rejected() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(200, text="not json{")

    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderMalformedOutput):
        await provider.embed(["hello"])


async def test_unit_timeout_maps_to_provider_timeout() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        raise httpx.ReadTimeout("slow body")

    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL, timeout_ms=50),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderTimeout):
        await provider.embed(["hello"])


async def test_unit_connect_timeout_is_unavailable() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectTimeout("no route")

    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderUnavailable):
        await provider.embed(["hello"])
    assert provider.ready is False


async def test_unit_connection_failure_is_unavailable_not_fake() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("refused")

    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderUnavailable):
        await provider.embed(["hello"])
    assert provider.ready is False


async def test_unit_missing_model_is_unavailable_never_downloads() -> None:
    seen: dict[str, object] = {}

    def handler(request: httpx.Request) -> httpx.Response:
        seen["path"] = request.url.path
        return httpx.Response(404, json={"error": "not found"})

    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model="missing:999"),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderUnavailable):
        await provider.embed(["hello"])
    assert seen["path"] == "/api/embed"


async def test_unit_rate_limit_and_server_errors() -> None:
    def handler_429(request: httpx.Request) -> httpx.Response:
        return httpx.Response(429, json={"error": "busy"})

    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=httpx.MockTransport(handler_429),
    )
    with pytest.raises(ProviderRateLimited):
        await provider.embed(["hello"])

    def handler_500(request: httpx.Request) -> httpx.Response:
        return httpx.Response(500, json={"error": "boom"})

    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL),
        transport=httpx.MockTransport(handler_500),
    )
    with pytest.raises(ProviderUnavailable):
        await provider.embed(["hello"])


async def test_unit_fake_provider_is_explicit_and_deterministic() -> None:
    provider = FakeEmbeddingProvider()
    assert provider.identity.name == "fake"
    first = await provider.embed(["same input"])
    second = await provider.embed(["same input"])
    assert first.vectors == second.vectors
    assert len(first.vectors[0]) == 768


# --- unit: HTTP route contract (in-process app) ------------------------------


def _route_settings() -> Settings:
    return Settings(
        environment="test",
        internal_token=SecretStr("test-token"),
        provider="fake",
        embedding_provider="fake",
        request_timeout_ms=1000,
        log_level="WARNING",
    )


async def test_unit_embeddings_route_contract() -> None:
    app = create_app(_route_settings())
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as client:
        response = await client.post(
            "/v1/embeddings",
            json={"inputs": ["alpha", "beta"]},
            headers={"Authorization": "Bearer test-token"},
        )
    assert response.status_code == 200
    body = response.json()
    assert body["dimensions"] == 768
    assert len(body["vectors"]) == 2
    assert body["model"].startswith("fake-")


async def test_unit_embeddings_route_requires_auth() -> None:
    app = create_app(_route_settings())
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as client:
        response = await client.post("/v1/embeddings", json={"inputs": ["alpha"]})
    assert response.status_code == 401


async def test_unit_embeddings_route_validates_inputs() -> None:
    app = create_app(_route_settings())
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as client:
        headers = {"Authorization": "Bearer test-token"}
        assert (
            await client.post("/v1/embeddings", json={"inputs": []}, headers=headers)
        ).status_code == 400
        assert (
            await client.post("/v1/embeddings", json={"inputs": [""]}, headers=headers)
        ).status_code == 400
        assert (
            await client.post("/v1/embeddings", json={"inputs": ["x"] * 33}, headers=headers)
        ).status_code == 400


async def test_unit_embeddings_error_mapping() -> None:
    from memory_atlas_ai.api.embeddings import _embedding_api_error
    from memory_atlas_ai.llm.errors import (
        ProviderMalformedOutput as Malformed,
    )
    from memory_atlas_ai.llm.errors import (
        ProviderRateLimited as RateLimited,
    )
    from memory_atlas_ai.llm.errors import (
        ProviderTimeout as Timeout,
    )
    from memory_atlas_ai.llm.errors import (
        ProviderUnavailable as Unavailable,
    )

    assert _embedding_api_error(Timeout("t")).status_code == 504
    assert _embedding_api_error(Timeout("t")).code == "provider_timeout"
    assert _embedding_api_error(Unavailable("u")).status_code == 503
    assert _embedding_api_error(RateLimited("r")).status_code == 429
    assert _embedding_api_error(Malformed("m")).status_code == 422


# --- failure path: dead endpoint, isolated config ---------------------------


async def test_failure_dead_endpoint_is_explicit_unavailable() -> None:
    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url="http://127.0.0.1:5599", model=_MODEL, timeout_ms=1000)
    )
    started = time.perf_counter()
    with pytest.raises(ProviderUnavailable):
        await provider.embed(["hello"])
    elapsed_ms = (time.perf_counter() - started) * 1000
    assert elapsed_ms < 10_000
    assert provider.ready is False


# --- live integration: real Ollama server -----------------------------------

_LIVE_INPUTS = [
    "Rust API routing and error handling",
    "Rust HTTP router and fallback behavior",
    "Frontend CSS layout and responsive styling",
    "PostgreSQL migration and database indexing",
]


def _cosine(a: object, b: object) -> float:
    assert isinstance(a, (list, tuple)) and isinstance(b, (list, tuple))
    xs = [float(x) for x in a]
    ys = [float(y) for y in b]
    dot = sum(x * y for x, y in zip(xs, ys, strict=True))
    na = math.sqrt(sum(x * x for x in xs))
    nb = math.sqrt(sum(y * y for y in ys))
    return dot / (na * nb)


@needs_live
async def test_live_embeddings_real_vectors() -> None:
    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL, timeout_ms=60_000)
    )
    latencies: list[int] = []
    all_vectors = []
    for text in _LIVE_INPUTS:
        started = time.perf_counter()
        result = await provider.embed([text])
        latencies.append(max(0, int((time.perf_counter() - started) * 1000)))
        assert result.dimensions == 768, f"expected 768 dims for {text!r}"
        vector = result.vectors[0]
        assert len(vector) == 768
        assert all(math.isfinite(v) for v in vector)
        assert any(v != 0.0 for v in vector), f"zero vector for {text!r}"
        all_vectors.append(vector)
        print(f"\nlive embed dims=768 latency_ms={latencies[-1]} input={text[:40]!r}")
    assert result.model == _MODEL
    avg_ms = sum(latencies) / len(latencies)
    print(f"live average latency_ms={avg_ms:.0f} over {len(latencies)} inputs")
    assert avg_ms < 60_000


@needs_live
async def test_live_repeated_input_is_consistent() -> None:
    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL, timeout_ms=60_000)
    )
    first = (await provider.embed([_LIVE_INPUTS[0]])).vectors[0]
    second = (await provider.embed([_LIVE_INPUTS[0]])).vectors[0]
    max_diff = max(abs(a - b) for a, b in zip(first, second, strict=True))
    print(f"\nlive repeat max_abs_diff={max_diff:.3e}")
    assert max_diff < 1e-4


@needs_live
async def test_live_related_outranks_unrelated() -> None:
    provider = OllamaEmbeddingProvider(
        OllamaEmbeddingConfig(base_url=_BASE, model=_MODEL, timeout_ms=60_000)
    )
    result = await provider.embed(_LIVE_INPUTS)
    assert len(result.vectors) == 4
    rust_routing, rust_router, frontend_css, pg_migration = result.vectors
    sim_related = _cosine(rust_routing, rust_router)
    sim_unrelated_a = _cosine(rust_routing, frontend_css)
    sim_unrelated_b = _cosine(rust_routing, pg_migration)
    print(
        f"\nlive cosine related(rust,rust)={sim_related:.4f} "
        f"unrelated(rust,css)={sim_unrelated_a:.4f} "
        f"unrelated(rust,pg)={sim_unrelated_b:.4f}"
    )
    assert sim_related > sim_unrelated_a
    assert sim_related > sim_unrelated_b


@needs_live
async def test_live_embeddings_route_end_to_end() -> None:
    settings = Settings(
        environment="test",
        internal_token=SecretStr("test-token"),
        provider="fake",
        embedding_provider="ollama",
        ollama_embedding_model=_MODEL,
        request_timeout_ms=1000,
        log_level="WARNING",
    )
    app = create_app(settings)
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as client:
        response = await client.post(
            "/v1/embeddings",
            json={"inputs": _LIVE_INPUTS[:2]},
            headers={"Authorization": "Bearer test-token"},
        )
    assert response.status_code == 200
    body = response.json()
    assert body["model"] == _MODEL
    assert body["dimensions"] == 768
    assert len(body["vectors"]) == 2
