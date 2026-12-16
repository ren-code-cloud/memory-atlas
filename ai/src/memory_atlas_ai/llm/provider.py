from __future__ import annotations

import json
import time
from dataclasses import dataclass
from datetime import datetime
from typing import TYPE_CHECKING, Protocol

if TYPE_CHECKING:
    from ..config import Settings

from ..retrieval.reference_context import (
    ReferenceContext,
    ReferenceContextItem,
    render_reference_context,
)
from ..schemas.ai_contract import SessionRecord


@dataclass(frozen=True, slots=True)
class ProviderIdentity:
    name: str
    model: str | None = None


@dataclass(frozen=True, slots=True)
class ProviderSession:
    session_id: str
    title: str
    started_at: datetime


@dataclass(frozen=True, slots=True)
class ProviderRequest:
    request_id: str
    session: ProviderSession
    records: tuple[SessionRecord, ...]
    prompt_version: str
    reference_context: tuple[ReferenceContextItem, ...] = ()

    @property
    def reference_context_prompt(self) -> str | None:
        return render_reference_context(ReferenceContext(items=self.reference_context))


@dataclass(frozen=True, slots=True)
class ProviderDraft:
    topics_json: str
    model: str | None
    duration_ms: int


class UnderstandingProvider(Protocol):
    @property
    def identity(self) -> ProviderIdentity: ...

    @property
    def ready(self) -> bool: ...

    async def propose(self, request: ProviderRequest) -> ProviderDraft: ...


class FakeUnderstandingProvider:
    def __init__(self) -> None:
        self._identity = ProviderIdentity(name="fake")

    @property
    def identity(self) -> ProviderIdentity:
        return self._identity

    @property
    def ready(self) -> bool:
        return True

    async def propose(self, request: ProviderRequest) -> ProviderDraft:
        started = time.perf_counter()
        topics = [self._topic(record) for record in request.records[:3]]
        payload = json.dumps({"topics": topics}, ensure_ascii=False)
        duration_ms = max(0, int((time.perf_counter() - started) * 1000))
        return ProviderDraft(
            topics_json=payload,
            model=self._identity.model,
            duration_ms=duration_ms,
        )

    @staticmethod
    def _topic(record: SessionRecord) -> dict[str, object]:
        summary = " ".join(record.content.split())[:280] or "Session record"
        knowledge = {
            "topicType": "implementation",
            "intent": {
                "statement": summary,
                "epistemicStatus": "inference",
                "evidenceRecordIds": [record.recordId],
            },
            "context": [
                {
                    "statement": summary,
                    "epistemicStatus": "fact",
                    "evidenceRecordIds": [record.recordId],
                }
            ],
            "requirements": [],
            "constraints": [],
            "investigation": [],
            "findings": [
                {
                    "statement": summary,
                    "epistemicStatus": "fact",
                    "evidenceRecordIds": [record.recordId],
                }
            ],
            "optionsConsidered": [],
            "decisions": [],
            "implementation": [],
            "validation": [],
            "outcomes": [],
            "lessons": [],
            "reusableKnowledge": [],
            "unresolved": [],
        }
        return {
            "title": summary[:80],
            "summary": summary,
            "knowledge": knowledge,
            "supportingRecordIds": [record.recordId],
            "confidence": 0.5,
        }


def build_provider(
    provider_name: str,
    settings: Settings | None = None,
) -> UnderstandingProvider:
    if provider_name == "fake":
        return FakeUnderstandingProvider()
    if provider_name == "ollama":
        if settings is None:
            raise ValueError("ollama provider requires application settings")
        from .cloud import CloudFallbackConfig
        from .ollama import OllamaProviderConfig, OllamaUnderstandingProvider

        return OllamaUnderstandingProvider(
            OllamaProviderConfig(
                base_url=settings.ollama_base_url,
                model=settings.ollama_model,
                fallback_model=settings.ollama_fallback_model,
                timeout_ms=settings.request_timeout_ms,
            ),
            CloudFallbackConfig(
                enabled=settings.cloud_fallback_enabled,
                provider=settings.cloud_provider,
                model=settings.cloud_model,
            ),
        )
    raise ValueError(f"unsupported provider: {provider_name}")
