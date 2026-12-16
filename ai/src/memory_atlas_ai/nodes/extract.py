from __future__ import annotations

from collections.abc import Sequence

from ..llm.provider import (
    ProviderDraft,
    ProviderRequest,
    ProviderSession,
    UnderstandingProvider,
)
from ..retrieval.reference_context import (
    ReferenceContext,
    ReferenceContextItem,
    bound_reference_context,
)
from ..schemas.ai_contract import SessionRecord, SessionUnderstandingRequest


async def extract_topics(
    provider: UnderstandingProvider,
    request: SessionUnderstandingRequest,
    records: Sequence[SessionRecord],
    prompt_version: str,
    reference_context: tuple[ReferenceContextItem, ...] = (),
) -> ProviderDraft:
    bounded_context = bound_reference_context(ReferenceContext(items=reference_context))
    return await provider.propose(
        ProviderRequest(
            request_id=request.requestId,
            session=ProviderSession(
                session_id=request.session.sessionId,
                title=request.session.title,
                started_at=request.session.startedAt,
            ),
            records=tuple(records),
            prompt_version=prompt_version,
            reference_context=bounded_context.items,
        )
    )
