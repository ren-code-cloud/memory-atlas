from __future__ import annotations

import json
from datetime import UTC, datetime
from typing import Any

import httpx
import pytest
from fastapi import FastAPI
from httpx import ASGITransport, AsyncClient
from pydantic import SecretStr

from memory_atlas_ai.api.app import create_app
from memory_atlas_ai.config import Settings
from memory_atlas_ai.llm.errors import (
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)
from memory_atlas_ai.llm.ollama import OllamaProviderConfig, OllamaUnderstandingProvider
from memory_atlas_ai.llm.openai_compatible import CloudProviderConfig, OpenAICompatibleProvider
from memory_atlas_ai.llm.provider import (
    ProviderDraft,
    ProviderIdentity,
    ProviderRequest,
    ProviderSession,
    UnderstandingProvider,
)
from memory_atlas_ai.llm.router import RoutedProvider, build_router
from memory_atlas_ai.schemas.ai_contract import SessionRecord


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


class ScriptedProvider:
    """Deterministic local stand-in with scripted outcomes and call counting."""

    def __init__(
        self,
        outcomes: list[str],
        *,
        ready: bool = True,
        name: str = "scripted",
    ) -> None:
        self._outcomes = list(outcomes)
        self._ready = ready
        self._identity = ProviderIdentity(name=name)
        self.calls = 0

    @property
    def identity(self) -> ProviderIdentity:
        return self._identity

    @property
    def ready(self) -> bool:
        return self._ready

    async def propose(self, request: ProviderRequest) -> ProviderDraft:
        self.calls += 1
        outcome = self._outcomes.pop(0) if self._outcomes else "ok"
        if outcome == "ok":
            return ProviderDraft(topics_json=valid_topics_content(), model=None, duration_ms=1)
        if outcome == "unavailable":
            raise ProviderUnavailable("local down")
        if outcome == "timeout":
            raise ProviderTimeout("local slow")
        if outcome == "rate-limited":
            raise ProviderRateLimited("local busy")
        if outcome == "malformed":
            raise ProviderMalformedOutput("local gibberish")
        raise AssertionError(f"unknown outcome {outcome}")


def cloud_provider(content: str = "", calls: list[str] | None = None) -> OpenAICompatibleProvider:
    body = content or valid_topics_content()

    def handler(request: httpx.Request) -> httpx.Response:
        if calls is not None:
            calls.append(request.url.path)
        assert "sk-" not in request.url.path
        return httpx.Response(200, json={"choices": [{"message": {"content": body}}]})

    return OpenAICompatibleProvider(
        CloudProviderConfig(
            provider="openai",
            model="gpt-4o-mini-test",
            base_url="https://api.openai.test/v1",
            api_key=SecretStr("sk-test-key"),
        ),
        transport=httpx.MockTransport(handler),
    )


def base_settings(**overrides: Any) -> Settings:
    values: dict[str, Any] = {
        "environment": "test",
        "internal_token": SecretStr("test-token"),
        "prompt_version": "test-v1",
        "request_timeout_ms": 10_000,
        "log_level": "WARNING",
    }
    values.update(overrides)
    return Settings(**values)


# --- local mode ------------------------------------------------------------


async def test_local_mode_delegates_without_cloud() -> None:
    local = ScriptedProvider(["ok"])
    router = RoutedProvider(mode="local", local=local)
    draft = await router.propose(make_request())
    assert local.calls == 1
    assert json.loads(draft.topics_json)["topics"][0]["supportingRecordIds"] == ["rec-1"]
    assert router.identity.name == "scripted"
    assert router.last_decision is not None and router.last_decision.source == "local"


async def test_local_mode_failure_never_touches_cloud() -> None:
    calls: list[str] = []
    router = RoutedProvider(
        mode="local",
        local=ScriptedProvider(["unavailable"]),
        cloud=cloud_provider(calls=calls),
        cloud_permitted=False,
    )
    with pytest.raises(ProviderUnavailable):
        await router.propose(make_request())
    assert calls == []


async def test_local_mode_ready_reflects_local() -> None:
    assert RoutedProvider(mode="local", local=ScriptedProvider(["ok"])).ready is True
    down = ScriptedProvider(["ok"], ready=False)
    assert RoutedProvider(mode="local", local=down).ready is False


# --- cloud mode ------------------------------------------------------------


async def test_cloud_mode_uses_only_cloud() -> None:
    local = ScriptedProvider(["ok"])
    cloud = cloud_provider()
    router = RoutedProvider(mode="cloud", local=local, cloud=cloud, cloud_permitted=True)
    draft = await router.propose(make_request())
    assert local.calls == 0
    assert draft.model == "gpt-4o-mini-test"
    assert router.identity.name == "openai"
    assert router.last_decision is not None and router.last_decision.source == "cloud-only"


async def test_cloud_mode_ready_requires_cloud() -> None:
    async def failing(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("down")

    cloud = OpenAICompatibleProvider(
        CloudProviderConfig(
            provider="openai",
            model="m",
            base_url="https://api.openai.test/v1",
            api_key=SecretStr("sk-test"),
        ),
        transport=httpx.MockTransport(failing),
    )
    router = RoutedProvider(mode="cloud", local=ScriptedProvider(["ok"]), cloud=cloud)
    assert router.ready is True  # configured; flips on first failure
    with pytest.raises(ProviderUnavailable):
        await router.propose(make_request())
    assert router.ready is False


# --- hybrid mode -----------------------------------------------------------


async def test_hybrid_local_success_makes_no_cloud_call() -> None:
    calls: list[str] = []
    router = RoutedProvider(
        mode="hybrid",
        local=ScriptedProvider(["ok"]),
        cloud=cloud_provider(calls=calls),
        cloud_permitted=True,
    )
    draft = await router.propose(make_request())
    assert calls == []
    assert router.last_decision is not None and router.last_decision.source == "local"
    assert json.loads(draft.topics_json)["topics"] != []


async def test_hybrid_falls_back_on_local_unavailable() -> None:
    router = RoutedProvider(
        mode="hybrid",
        local=ScriptedProvider(["unavailable"]),
        cloud=cloud_provider(),
        cloud_permitted=True,
    )
    draft = await router.propose(make_request())
    assert draft.model == "gpt-4o-mini-test"
    assert router.identity.name == "openai"
    assert router.identity.model == "gpt-4o-mini-test"
    assert router.last_decision is not None
    assert router.last_decision.source == "cloud"
    assert "fallback" in router.last_decision.reason


async def test_hybrid_without_permission_raises_local_error() -> None:
    calls: list[str] = []
    router = RoutedProvider(
        mode="hybrid",
        local=ScriptedProvider(["unavailable"]),
        cloud=cloud_provider(calls=calls),
        cloud_permitted=False,
    )
    with pytest.raises(ProviderUnavailable, match="local down"):
        await router.propose(make_request())
    assert calls == []


async def test_hybrid_retries_malformed_locally_without_cloud() -> None:
    calls: list[str] = []
    router = RoutedProvider(
        mode="hybrid",
        local=ScriptedProvider(["malformed", "ok"]),
        cloud=cloud_provider(calls=calls),
        cloud_permitted=True,
    )
    draft = await router.propose(make_request())
    assert json.loads(draft.topics_json)["topics"] != []
    assert router.last_decision is not None and router.last_decision.source == "local-retry"
    assert calls == []


async def test_hybrid_persistent_malformed_never_reaches_cloud() -> None:
    calls: list[str] = []
    router = RoutedProvider(
        mode="hybrid",
        local=ScriptedProvider(["malformed", "malformed"]),
        cloud=cloud_provider(calls=calls),
        cloud_permitted=True,
    )
    with pytest.raises(ProviderMalformedOutput):
        await router.propose(make_request())
    assert calls == []


@pytest.mark.parametrize("outcome", ["timeout", "rate-limited"])
async def test_hybrid_policy_failures_never_trigger_cloud(outcome: str) -> None:
    calls: list[str] = []
    router = RoutedProvider(
        mode="hybrid",
        local=ScriptedProvider([outcome]),
        cloud=cloud_provider(calls=calls),
        cloud_permitted=True,
    )
    with pytest.raises((ProviderTimeout, ProviderRateLimited)):
        await router.propose(make_request())
    assert calls == []


async def test_hybrid_ready_reflects_either_provider() -> None:
    down_cloud = cloud_provider()
    down_cloud._ready = False
    assert (
        RoutedProvider(
            mode="hybrid",
            local=ScriptedProvider(["ok"]),
            cloud=down_cloud,
            cloud_permitted=True,
        ).ready
        is True
    )
    assert (
        RoutedProvider(
            mode="hybrid",
            local=ScriptedProvider(["ok"], ready=False),
            cloud=cloud_provider(),
            cloud_permitted=True,
        ).ready
        is True
    )
    assert (
        RoutedProvider(
            mode="hybrid",
            local=ScriptedProvider(["ok"], ready=False),
            cloud=down_cloud,
            cloud_permitted=True,
        ).ready
        is False
    )
    assert (
        RoutedProvider(
            mode="hybrid",
            local=ScriptedProvider(["ok"], ready=False),
            cloud=cloud_provider(),
            cloud_permitted=False,
        ).ready
        is False
    )


# --- wiring -----------------------------------------------------------------


def test_build_router_local_has_no_cloud_client() -> None:
    router = build_router(base_settings(provider="fake", routing_mode="local"))
    assert isinstance(router, RoutedProvider)
    assert router.identity.name == "fake"
    assert router._cloud is None
    assert router.ready is True


def test_build_router_cloud_mode_requires_no_local_call() -> None:
    router = build_router(
        base_settings(
            provider="fake",
            routing_mode="cloud",
            cloud_provider="openai",
            cloud_model="gpt-4o-mini-test",
            cloud_api_key=SecretStr("sk-test-key"),
        )
    )
    assert router.identity.name == "openai"
    assert router._local.identity.name == "fake"


def test_build_router_rejects_incomplete_cloud() -> None:
    with pytest.raises(ValueError, match="AI_CLOUD"):
        build_router(
            base_settings(
                provider="fake",
                routing_mode="hybrid",
                cloud_fallback_enabled=True,
            )
        )


async def test_hybrid_end_to_end_through_app_falls_back_to_cloud() -> None:
    def tags(request: httpx.Request) -> httpx.Response:
        return httpx.Response(200, json={"models": []})

    local: UnderstandingProvider = OllamaUnderstandingProvider(
        OllamaProviderConfig(base_url="http://127.0.0.1:11434"),
        transport=httpx.MockTransport(tags),
    )
    router = RoutedProvider(
        mode="hybrid", local=local, cloud=cloud_provider(), cloud_permitted=True
    )
    settings = base_settings()
    app: FastAPI = create_app(settings, router)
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
    assert body["meta"]["provider"] == "openai"
    assert body["meta"]["model"] == "gpt-4o-mini-test"
    assert len(body["topics"]) == 1
