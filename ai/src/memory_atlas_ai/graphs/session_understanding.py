from __future__ import annotations

import asyncio
from typing import TypedDict, cast

from langgraph.graph import END, START, StateGraph

from ..llm.errors import ProviderTimeout
from ..llm.provider import ProviderDraft, UnderstandingProvider
from ..nodes.extract import extract_topics
from ..nodes.redact import redact_records, redact_text
from ..nodes.retrieval import retrieve_reference_context
from ..nodes.validate import validate_provider_topics
from ..retrieval.port import RetrievalPort
from ..retrieval.reference_context import (
    ReferenceContext,
    ReferenceContextLimits,
)
from ..schemas.ai_contract import (
    SessionRecord,
    SessionUnderstandingRequest,
    SessionUnderstandingResponse,
    TopicProposal,
    UnderstandingMeta,
    UnderstandingWarning,
)


class SessionUnderstandingState(TypedDict, total=False):
    request: SessionUnderstandingRequest
    redacted_records: list[SessionRecord]
    sensitive_content: bool
    reference_context: ReferenceContext
    provider_draft: ProviderDraft
    topics: list[TopicProposal]
    warnings: list[UnderstandingWarning]


class SessionUnderstandingWorkflow:
    def __init__(
        self,
        provider: UnderstandingProvider,
        prompt_version: str,
        timeout_ms: int,
        *,
        retriever: RetrievalPort | None = None,
        reference_limits: ReferenceContextLimits | None = None,
    ) -> None:
        self._provider = provider
        self._prompt_version = prompt_version
        self._timeout_seconds = timeout_ms / 1000
        self._retriever = retriever
        self._reference_limits = reference_limits or ReferenceContextLimits(
            max_items=3,
            max_chars_per_item=1_000,
            max_total_chars=3_000,
        )
        builder = StateGraph(SessionUnderstandingState)
        builder.add_node("redact", self._redact)
        builder.add_node("extract", self._extract)
        builder.add_node("validate", self._validate)
        builder.add_edge(START, "redact")
        if self._retriever is None:
            builder.add_edge("redact", "extract")
        else:
            builder.add_node("retrieve", self._retrieve)
            builder.add_conditional_edges(
                "redact",
                self._route_after_redact,
                {"retrieve": "retrieve", "extract": "extract"},
            )
            builder.add_edge("retrieve", "extract")
        builder.add_edge("extract", "validate")
        builder.add_edge("validate", END)
        self._graph = builder.compile()

    def _redact(self, state: SessionUnderstandingState) -> dict[str, object]:
        request = state["request"]
        records, changed = redact_records(request.records)
        title, title_changed = redact_text(request.session.title)
        if title_changed:
            changed = True
        redacted_request = request.model_copy(
            update={"session": request.session.model_copy(update={"title": title})}
        )
        warnings: list[UnderstandingWarning] = []
        if changed:
            warnings.append(
                UnderstandingWarning(
                    code="sensitive_content_redacted",
                    message="Sensitive content detected; proposals suppressed.",
                )
            )
        return {
            "request": redacted_request,
            "redacted_records": records,
            "sensitive_content": changed,
            "warnings": warnings,
        }

    def _route_after_redact(self, state: SessionUnderstandingState) -> str:
        if state.get("sensitive_content", False):
            return "extract"
        return "retrieve"

    async def _retrieve(self, state: SessionUnderstandingState) -> dict[str, object]:
        retriever = self._retriever
        if retriever is None:
            return {"reference_context": ReferenceContext()}
        if state.get("sensitive_content", False):
            return {"reference_context": ReferenceContext()}
        request = state["request"]
        reference_context = await retrieve_reference_context(
            retriever,
            title=request.session.title,
            records=state["redacted_records"],
            project_id=request.session.projectId,
            limits=self._reference_limits,
        )
        return {
            "reference_context": reference_context,
        }

    async def _extract(self, state: SessionUnderstandingState) -> dict[str, object]:
        if state.get("sensitive_content", False):
            return {
                "provider_draft": ProviderDraft(
                    topics_json='{"topics": []}',
                    model=None,
                    duration_ms=0,
                )
            }
        draft = await extract_topics(
            self._provider,
            state["request"],
            state["redacted_records"],
            self._prompt_version,
            tuple(state.get("reference_context", ReferenceContext()).items),
        )
        return {"provider_draft": draft}

    def _validate(self, state: SessionUnderstandingState) -> dict[str, object]:
        request = state["request"]
        draft = state["provider_draft"]
        valid_record_ids = {record.recordId for record in request.records}
        topics, warnings = validate_provider_topics(
            draft.topics_json,
            valid_record_ids,
            state.get("warnings", []),
        )
        return {"topics": topics, "warnings": warnings}

    async def run(
        self,
        request: SessionUnderstandingRequest,
    ) -> SessionUnderstandingResponse:
        try:
            state = cast(
                SessionUnderstandingState,
                await asyncio.wait_for(
                    self._graph.ainvoke(
                        {"request": request},
                        config={"recursion_limit": 10},
                    ),
                    timeout=self._timeout_seconds,
                ),
            )
        except TimeoutError as exc:
            raise ProviderTimeout("provider timed out") from exc

        draft = state["provider_draft"]
        warnings = state.get("warnings", [])
        return SessionUnderstandingResponse(
            requestId=request.requestId,
            sessionId=request.session.sessionId,
            topics=state["topics"],
            meta=UnderstandingMeta(
                provider=self._provider.identity.name,
                model=draft.model,
                promptVersion=self._prompt_version,
                durationMs=max(0, draft.duration_ms),
            ),
            warnings=warnings or None,
        )
