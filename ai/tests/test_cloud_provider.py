from __future__ import annotations

import json
from collections.abc import Callable
from datetime import UTC, datetime

import httpx
import pytest
from pydantic import SecretStr

from memory_atlas_ai.llm.errors import (
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)
from memory_atlas_ai.llm.openai_compatible import (
    CloudProviderConfig,
    OpenAICompatibleProvider,
    resolve_cloud_base_url,
)
from memory_atlas_ai.llm.provider import ProviderRequest, ProviderSession
from memory_atlas_ai.schemas.ai_contract import SessionRecord

_MODEL = "gpt-4o-mini-test"
_KEY = "sk-test-key-do-not-use"


def make_request() -> ProviderRequest:
    return ProviderRequest(
        request_id="req-1",
        session=ProviderSession(
            session_id="session-1",
            title="Test session",
            started_at=datetime(2026, 10, 26, 9, 59, 0, tzinfo=UTC),
        ),
        records=(
            SessionRecord(
                recordId="rec-1",
                sequence=0,
                author="human",
                content="We implemented a bounded session-understanding workflow.",
                occurredAt=datetime(2026, 10, 26, 10, 0, 0, tzinfo=UTC),
            ),
        ),
        prompt_version="session-understanding-v1",
    )


def valid_topics_content() -> str:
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


def make_provider(
    handler: Callable[[httpx.Request], httpx.Response], key: str = _KEY
) -> tuple[OpenAICompatibleProvider, list[httpx.Request]]:
    seen: list[httpx.Request] = []

    def wrapped(request: httpx.Request) -> httpx.Response:
        seen.append(request)
        return handler(request)

    provider = OpenAICompatibleProvider(
        CloudProviderConfig(
            provider="openai",
            model=_MODEL,
            base_url="https://api.openai.test/v1",
            api_key=SecretStr(key),
        ),
        transport=httpx.MockTransport(wrapped),
    )
    return provider, seen


def chat_response(content: str, status: int = 200) -> httpx.Response:
    return httpx.Response(200, json={"choices": [{"message": {"content": content}}]})


async def test_happy_path_uses_bearer_and_json_mode(
    caplog: pytest.LogCaptureFixture,
) -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        assert request.url.path.endswith("/chat/completions")
        assert request.headers["authorization"] == f"Bearer {_KEY}"
        body = json.loads(request.content.decode())
        assert body["model"] == _MODEL
        assert body["response_format"] == {"type": "json_object"}
        assert body["temperature"] == 0
        assert body["stream"] is False
        assert isinstance(body["messages"], list) and len(body["messages"]) == 2
        return chat_response(valid_topics_content())

    provider, _ = make_provider(handler)
    with caplog.at_level("INFO", logger="memory_atlas_ai.llm.openai_compatible"):
        draft = await provider.propose(make_request())
    assert draft.model == _MODEL
    assert provider.identity.name == "openai"
    assert provider.ready is True
    assert json.loads(draft.topics_json)["topics"][0]["supportingRecordIds"] == ["rec-1"]
    assert _KEY not in caplog.text
    assert "bounded session-understanding workflow" not in caplog.text.lower()


async def test_auth_failure_is_controlled() -> None:
    provider, _ = make_provider(lambda request: httpx.Response(401, json={"error": "bad key"}))
    with pytest.raises(ProviderUnavailable, match="authentication"):
        await provider.propose(make_request())
    assert provider.ready is False


async def test_rate_limit_maps_correctly() -> None:
    provider, _ = make_provider(lambda request: httpx.Response(429, json={"error": "slow"}))
    with pytest.raises(ProviderRateLimited):
        await provider.propose(make_request())


async def test_timeout_maps_correctly() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        raise httpx.ReadTimeout("slow")

    provider, _ = make_provider(handler)
    with pytest.raises(ProviderTimeout):
        await provider.propose(make_request())


async def test_connection_failure_is_controlled() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("refused")

    provider, _ = make_provider(handler)
    with pytest.raises(ProviderUnavailable, match="Cannot reach cloud provider"):
        await provider.propose(make_request())
    assert provider.ready is False


async def test_server_error_maps_correctly() -> None:
    provider, _ = make_provider(lambda request: httpx.Response(500, json={}))
    with pytest.raises(ProviderUnavailable, match="status 500"):
        await provider.propose(make_request())


@pytest.mark.parametrize(
    "response",
    [
        httpx.Response(200, content=b"not json{{{"),
        httpx.Response(200, json={"choices": []}),
        httpx.Response(200, json={"choices": [{"message": {}}]}),
        httpx.Response(200, json={"choices": [{"message": {"content": json.dumps([])}}]}),
        httpx.Response(200, json={"unrelated": True}),
    ],
    ids=["raw", "no-choices", "no-message", "no-topics", "no-object"],
)
async def test_malformed_responses_are_rejected(response: httpx.Response) -> None:
    provider, _ = make_provider(lambda request: response)
    with pytest.raises(ProviderMalformedOutput):
        await provider.propose(make_request())


def test_missing_api_key_rejected_at_construction() -> None:
    with pytest.raises(ValueError, match="API key"):
        OpenAICompatibleProvider(
            CloudProviderConfig(
                provider="openai",
                model=_MODEL,
                base_url="https://api.openai.test/v1",
                api_key=SecretStr(""),
            )
        )


def test_resolve_cloud_base_url() -> None:
    assert resolve_cloud_base_url("openai", None) == "https://api.openai.com/v1"
    assert resolve_cloud_base_url("openai", "https://proxy.local/v1/") == "https://proxy.local/v1"
    with pytest.raises(ValueError, match="AI_CLOUD_BASE_URL is required"):
        resolve_cloud_base_url("custom-vendor", None)
