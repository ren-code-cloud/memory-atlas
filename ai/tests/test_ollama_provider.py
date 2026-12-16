from __future__ import annotations

import json
from datetime import UTC, datetime

import httpx
import pytest
from fastapi import FastAPI
from httpx import ASGITransport, AsyncClient
from pydantic import SecretStr, ValidationError

from memory_atlas_ai.api.app import create_app
from memory_atlas_ai.config import Settings
from memory_atlas_ai.llm.cloud import CloudFallbackConfig, cloud_unavailable_error
from memory_atlas_ai.llm.errors import (
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)
from memory_atlas_ai.llm.hardware import (
    assess_suitability,
    estimate_footprint_bytes,
    parse_parameter_count,
    quant_bits_per_weight,
)
from memory_atlas_ai.llm.ollama import (
    OllamaModelInfo,
    OllamaProviderConfig,
    OllamaUnderstandingProvider,
    build_session_messages,
    parse_tags_response,
    select_ollama_model,
)
from memory_atlas_ai.llm.provider import ProviderRequest, ProviderSession, build_provider
from memory_atlas_ai.schemas.ai_contract import SessionRecord

_MB = 1024**2
_GB = 1024**3

_RAM_16GB = 16 * _GB
_VRAM_4GB = 4 * _GB


def make_record(record_id: str = "rec-1") -> SessionRecord:
    return SessionRecord(
        recordId=record_id,
        sequence=0,
        author="human",
        content="We implemented a bounded session-understanding workflow.",
        occurredAt=datetime(2026, 10, 26, 10, 0, 0, tzinfo=UTC),
    )


def make_request() -> ProviderRequest:
    return ProviderRequest(
        request_id="req-1",
        session=ProviderSession(
            session_id="session-1",
            title="Test session",
            started_at=datetime(2026, 10, 26, 9, 59, 0, tzinfo=UTC),
        ),
        records=(make_record(),),
        prompt_version="session-understanding-v1",
    )


def make_info(
    name: str,
    parameter_size: str | None = "3.2B",
    quantization: str | None = "Q4_K_M",
    capabilities: tuple[str, ...] = ("completion",),
) -> OllamaModelInfo:
    from memory_atlas_ai.llm.hardware import parse_parameter_count as parse

    return OllamaModelInfo(
        name=name,
        size_bytes=None,
        parameter_size=parameter_size,
        parameters=parse(parameter_size),
        quantization=quantization,
        family="test",
        context_length=8192,
        capabilities=capabilities,
    )


def tags_transport(
    models: list[dict[str, object]],
    *,
    chat_content: str | None = None,
    calls: list[str] | None = None,
    chat_status: int = 200,
) -> httpx.MockTransport:
    def handler(request: httpx.Request) -> httpx.Response:
        if calls is not None:
            calls.append(request.url.path)
        assert request.url.path != "/api/pull", "must never attempt a model download"
        if request.url.path == "/api/tags":
            return httpx.Response(200, json={"models": models})
        if request.url.path == "/api/chat":
            body = chat_content or json.dumps({"topics": []})
            return httpx.Response(chat_status, json={"message": {"content": body}})
        return httpx.Response(404, json={"error": "unexpected path"})

    return httpx.MockTransport(handler)


def tag_entry(
    name: str,
    parameter_size: str | None = "3.2B",
    quantization: str | None = "Q4_K_M",
    capabilities: list[str] | None = None,
) -> dict[str, object]:
    entry: dict[str, object] = {"name": name, "size": 2_000_000_000}
    details: dict[str, object] = {}
    if parameter_size is not None:
        details["parameter_size"] = parameter_size
    if quantization is not None:
        details["quantization_level"] = quantization
    details["family"] = "test"
    details["context_length"] = 8192
    entry["details"] = details
    if capabilities is not None:
        entry["capabilities"] = capabilities
    return entry


# --- configuration --------------------------------------------------------


def test_ollama_defaults() -> None:
    settings = Settings(internal_token=SecretStr("test-token"))
    assert settings.provider == "fake"
    assert settings.ollama_base_url == "http://127.0.0.1:11434"
    assert settings.ollama_model == ""
    assert settings.ollama_fallback_model is None
    assert settings.cloud_fallback_enabled is False
    assert settings.cloud_provider is None
    assert settings.cloud_model is None


def test_ollama_base_url_validation() -> None:
    with pytest.raises(ValidationError):
        Settings(internal_token=SecretStr("t"), ollama_base_url="ftp://example Ollama")
    with pytest.raises(ValidationError):
        Settings(internal_token=SecretStr("t"), ollama_base_url="http://user:pw@host/v1")


def test_cloud_fallback_requires_provider_and_model() -> None:
    with pytest.raises(ValidationError):
        Settings(internal_token=SecretStr("t"), cloud_fallback_enabled=True)
    with pytest.raises(ValidationError):
        Settings(
            internal_token=SecretStr("t"),
            routing_mode="hybrid",
            cloud_fallback_enabled=True,
            cloud_provider="example",
        )
    settings = Settings(
        internal_token=SecretStr("t"),
        routing_mode="hybrid",
        cloud_fallback_enabled=True,
        cloud_provider="openai",
        cloud_model="example-model",
        cloud_api_key=SecretStr("test-key"),
    )
    assert settings.cloud_fallback_enabled is True


def test_local_mode_rejects_cloud_fallback() -> None:
    with pytest.raises(ValidationError, match="local routing mode"):
        Settings(
            internal_token=SecretStr("t"),
            routing_mode="local",
            cloud_fallback_enabled=True,
            cloud_provider="example",
            cloud_model="example-model",
            cloud_api_key=SecretStr("test-key"),
        )


def test_cloud_mode_requires_credentials() -> None:
    with pytest.raises(ValidationError, match="AI_CLOUD_API_KEY"):
        Settings(
            internal_token=SecretStr("t"),
            routing_mode="cloud",
            cloud_provider="example",
            cloud_model="example-model",
        )
    with pytest.raises(ValidationError, match="AI_CLOUD_BASE_URL"):
        Settings(
            internal_token=SecretStr("t"),
            routing_mode="cloud",
            cloud_provider="custom-vendor",
            cloud_model="example-model",
            cloud_api_key=SecretStr("test-key"),
        )
    settings = Settings(
        internal_token=SecretStr("t"),
        routing_mode="cloud",
        cloud_provider="openai",
        cloud_model="gpt-4o-mini",
        cloud_api_key=SecretStr("test-key"),
    )
    assert settings.routing_mode == "cloud"


def test_ollama_allowed_in_production() -> None:
    settings = Settings(
        environment="production",
        internal_token=SecretStr("x" * 32),
        provider="ollama",
    )
    assert settings.provider == "ollama"


def test_build_provider_ollama_needs_settings() -> None:
    with pytest.raises(ValueError, match="requires application settings"):
        build_provider("ollama")
    settings = Settings(internal_token=SecretStr("t"), provider="ollama")
    provider = build_provider("ollama", settings)
    assert isinstance(provider, OllamaUnderstandingProvider)
    assert provider.identity.name == "ollama"


def test_build_provider_rejects_unknown() -> None:
    with pytest.raises(ValueError, match="unsupported provider"):
        build_provider("mystery", Settings(internal_token=SecretStr("t")))


# --- tags parsing / selection ---------------------------------------------


def test_parse_tags_response_skips_malformed_rows() -> None:
    parsed = parse_tags_response(
        {
            "models": [
                tag_entry("good:3b"),
                {"name": "", "details": {}},
                {"size": 1},
                "not-a-dict",
            ]
        }
    )
    assert [model.name for model in parsed] == ["good:3b"]
    assert parsed[0].quantization == "Q4_K_M"
    assert parsed[0].parameters == 3_200_000_000
    assert parse_tags_response({}) == []
    assert parse_tags_response([]) == []


def test_embedding_only_model_never_auto_selected() -> None:
    models = [
        make_info(
            "nomic-embed-text:latest",
            parameter_size="137M",
            quantization="F16",
            capabilities=("embedding",),
        ),
    ]
    with pytest.raises(ProviderUnavailable, match=r"No completion-capable.*ollama pull"):
        select_ollama_model(models)


def test_explicit_model_selection_without_code_changes() -> None:
    models = [
        make_info("small:3b", parameter_size="3.2B"),
        make_info("big:8b", parameter_size="8.0B"),
    ]
    resources = __import__(
        "memory_atlas_ai.llm.hardware", fromlist=["MachineResources"]
    ).MachineResources(
        total_ram_bytes=_RAM_16GB, total_vram_bytes=_VRAM_4GB, free_vram_bytes=_VRAM_4GB
    )
    first = select_ollama_model(models, preferred="small:3b", resources=resources)
    second = select_ollama_model(models, preferred="big:8b", resources=resources)
    assert (first.info.name, first.source) == ("small:3b", "configured")
    assert (second.info.name, second.source) == ("big:8b", "configured")


def test_missing_preferred_falls_back_to_configured_alternative() -> None:
    models = [make_info("fallback:3b")]
    selected = select_ollama_model(models, preferred="missing:8b", fallback="fallback:3b")
    assert (selected.info.name, selected.source) == ("fallback:3b", "fallback")


def test_missing_preferred_without_fallback_is_actionable() -> None:
    with pytest.raises(
        ProviderUnavailable, match=r"not installed.*Automatic downloads are disabled"
    ):
        select_ollama_model([make_info("other:3b")], preferred="missing:8b")


def test_embedding_only_preferred_is_rejected() -> None:
    models = [make_info("embed:1b", capabilities=("embedding",))]
    with pytest.raises(ProviderUnavailable, match="embedding-only"):
        select_ollama_model(models, preferred="embed:1b")


def test_hardware_ranking_prefers_reliable_vram_fit() -> None:
    from memory_atlas_ai.llm.hardware import MachineResources

    resources = MachineResources(
        total_ram_bytes=_RAM_16GB, total_vram_bytes=_VRAM_4GB, free_vram_bytes=_VRAM_4GB
    )
    small = make_info("small:3b", parameter_size="3.2B", quantization="Q4_K_M")
    big = make_info("big:8b", parameter_size="8.0B", quantization="Q4_K_M")
    selected = select_ollama_model([big, small], resources=resources)
    assert selected.info.name == "small:3b"
    assert selected.source == "auto"
    small_fit = assess_suitability(
        parameters=small.parameters,
        quantization=small.quantization,
        context_length=8192,
        total_ram_bytes=_RAM_16GB,
        total_vram_bytes=_VRAM_4GB,
    )
    big_fit = assess_suitability(
        parameters=big.parameters,
        quantization=big.quantization,
        context_length=8192,
        total_ram_bytes=_RAM_16GB,
        total_vram_bytes=_VRAM_4GB,
    )
    assert small_fit.tier == "gpu"
    assert big_fit.tier == "cpu"


def test_unknown_parameter_count_is_unsuitable() -> None:
    fit = assess_suitability(
        parameters=None,
        quantization=None,
        context_length=None,
        total_ram_bytes=_RAM_16GB,
        total_vram_bytes=_VRAM_4GB,
    )
    assert fit.tier == "unsuitable"


def test_parameter_and_quant_helpers() -> None:
    assert parse_parameter_count("8.0B") == 8_000_000_000
    assert parse_parameter_count("137M") == 137_000_000
    assert parse_parameter_count("nonsense") is None
    assert quant_bits_per_weight("Q4_K_M") == pytest.approx(4.8)
    assert quant_bits_per_weight(None) >= 6.0
    assert estimate_footprint_bytes(None, None, None) is None
    small = estimate_footprint_bytes(3_200_000_000, "Q4_K_M", 8192)
    big = estimate_footprint_bytes(8_000_000_000, "Q4_K_M", 8192)
    assert small is not None and big is not None and small < big


# --- provider behavior -----------------------------------------------------


def valid_topic_content() -> str:
    statement = "A bounded workflow was implemented."
    claim = {"statement": statement, "epistemicStatus": "fact", "evidenceRecordIds": ["rec-1"]}
    return json.dumps(
        {
            "topics": [
                {
                    "title": "Bounded workflow",
                    "summary": statement,
                    "knowledge": {
                        "topicType": "implementation",
                        "intent": {**claim, "epistemicStatus": "inference"},
                        "context": [claim],
                        "requirements": [],
                        "constraints": [],
                        "investigation": [],
                        "findings": [claim],
                        "optionsConsidered": [],
                        "decisions": [],
                        "implementation": [],
                        "validation": [],
                        "outcomes": [],
                        "lessons": [],
                        "reusableKnowledge": [],
                        "unresolved": [],
                    },
                    "supportingRecordIds": ["rec-1"],
                    "confidence": 0.5,
                }
            ]
        }
    )


async def test_happy_path_records_model_and_quantization() -> None:
    from memory_atlas_ai.llm.hardware import MachineResources

    transport = tags_transport([tag_entry("test:3b")], chat_content=valid_topic_content())
    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434", model="test:3b"),
        transport=transport,
        resources=MachineResources(_RAM_16GB, _VRAM_4GB, _VRAM_4GB),
    )
    draft = await provider.propose(make_request())
    assert draft.model == "test:3b (Q4_K_M)"
    assert provider.identity.model == "test:3b (Q4_K_M)"
    assert provider.ready is True
    payload = json.loads(draft.topics_json)
    assert len(payload["topics"]) == 1


async def test_inference_missing_model_never_downloads() -> None:
    calls: list[str] = []
    transport = tags_transport(
        [tag_entry("gone:3b")],
        calls=calls,
        chat_content="",
        chat_status=404,
    )
    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434", model="gone:3b"),
        transport=transport,
    )
    with pytest.raises(ProviderUnavailable, match="refusing to download"):
        await provider.propose(make_request())
    assert "/api/pull" not in calls


async def test_unreachable_server_is_controlled_and_marks_not_ready() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("refused")

    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434"),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderUnavailable, match="Cannot reach Ollama"):
        await provider.propose(make_request())
    assert provider.ready is False


async def test_chat_timeout_maps_to_provider_timeout() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        if request.url.path == "/api/tags":
            return httpx.Response(200, json={"models": [tag_entry("test:3b")]})
        raise httpx.ReadTimeout("slow")

    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434", model="test:3b", timeout_ms=1000),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderTimeout):
        await provider.propose(make_request())


async def test_chat_rate_limit_maps_correctly() -> None:
    transport = tags_transport([tag_entry("test:3b")], chat_status=429)
    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434", model="test:3b"),
        transport=transport,
    )
    with pytest.raises(ProviderRateLimited):
        await provider.propose(make_request())


async def test_chat_non_json_output_is_malformed() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        if request.url.path == "/api/tags":
            return httpx.Response(200, json={"models": [tag_entry("test:3b")]})
        return httpx.Response(200, json={"message": {"content": "not json at all"}})

    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434", model="test:3b"),
        transport=httpx.MockTransport(handler),
    )
    with pytest.raises(ProviderMalformedOutput):
        await provider.propose(make_request())


async def test_unavailable_model_logs_actionable_reason(
    caplog: pytest.LogCaptureFixture,
) -> None:
    transport = tags_transport([])
    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434"),
        CloudFallbackConfig(),
        transport=transport,
    )
    with (
        caplog.at_level("WARNING", logger="memory_atlas_ai.llm.ollama"),
        pytest.raises(ProviderUnavailable),
    ):
        await provider.propose(make_request())
    assert "ollama_model_unavailable" in caplog.text
    assert "ollama pull" in caplog.text


async def test_cloud_disabled_error_is_explicit() -> None:
    transport = tags_transport([])
    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434"),
        CloudFallbackConfig(),
        transport=transport,
    )
    with pytest.raises(ProviderUnavailable, match="Cloud fallback is disabled"):
        await provider.propose(make_request())


async def test_cloud_enabled_without_implementation_is_explicit() -> None:
    transport = tags_transport([])
    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434"),
        CloudFallbackConfig(enabled=True, provider="example", model="example-model"),
        transport=transport,
    )
    with pytest.raises(ProviderUnavailable, match="no cloud provider implementation"):
        await provider.propose(make_request())


def test_cloud_unavailable_error_never_silent() -> None:
    disabled = cloud_unavailable_error(CloudFallbackConfig(), reason="no models")
    assert "disabled" in str(disabled)
    enabled = cloud_unavailable_error(
        CloudFallbackConfig(enabled=True, provider="p", model="m"), reason="no models"
    )
    assert "no cloud provider implementation" in str(enabled)


def test_prompt_marks_records_as_untrusted_data() -> None:
    messages = build_session_messages(make_request())
    assert messages[0]["role"] == "system"
    assert "UNTRUSTED DATA" in messages[0]["content"]
    assert '"topics"' in messages[0]["content"]
    assert "rec-1" in messages[0]["content"] or "rec-1" in messages[1]["content"]
    assert messages[1]["role"] == "user"


async def test_ollama_provider_end_to_end_through_app() -> None:
    from memory_atlas_ai.llm.hardware import MachineResources

    transport = tags_transport([tag_entry("test:3b")], chat_content=valid_topic_content())
    settings = Settings(
        environment="test",
        internal_token=SecretStr("test-token"),
        provider="ollama",
        prompt_version="test-v1",
        request_timeout_ms=10_000,
        log_level="WARNING",
        ollama_model="test:3b",
    )
    provider = OllamaUnderstandingProvider(
        OllamaProviderConfig(
            base_url="http://127.0.0.1:11434",
            model="test:3b",
            timeout_ms=settings.request_timeout_ms,
        ),
        transport=transport,
        resources=MachineResources(_RAM_16GB, _VRAM_4GB, _VRAM_4GB),
    )
    app: FastAPI = create_app(settings, provider)
    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://test") as client:
        response = await client.post(
            "/v1/session-understanding/proposals",
            headers={"Authorization": "Bearer test-token"},
            json={
                "requestId": "req-1",
                "session": {
                    "sessionId": "session-1",
                    "title": "Test session",
                    "startedAt": "2026-10-26T09:59:00Z",
                },
                "records": [
                    {
                        "recordId": "rec-1",
                        "sequence": 0,
                        "author": "human",
                        "content": "We implemented a bounded session-understanding workflow.",
                        "occurredAt": "2026-10-26T10:00:00Z",
                    }
                ],
            },
        )
    assert response.status_code == 200
    body = response.json()
    assert body["meta"]["provider"] == "ollama"
    assert body["meta"]["model"] == "test:3b (Q4_K_M)"
    assert len(body["topics"]) == 1
