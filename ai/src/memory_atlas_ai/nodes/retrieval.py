from __future__ import annotations

from collections.abc import Sequence

from ..retrieval.errors import RetrievalIdentityError
from ..retrieval.port import RetrievalPort
from ..retrieval.reference_context import (
    ReferenceContext,
    ReferenceContextLimits,
    fit_reference_context,
)
from ..retrieval.rust_retriever import bound_query_utf16
from ..schemas.ai_contract import SessionRecord


def build_retrieval_query(
    title: str,
    records: Sequence[SessionRecord],
) -> str:
    return bound_query_utf16(" ".join((title, *(record.content for record in records[:3]))))


async def retrieve_reference_context(
    retriever: RetrievalPort,
    *,
    title: str,
    records: Sequence[SessionRecord],
    project_id: str | None,
    limits: ReferenceContextLimits,
) -> ReferenceContext:
    if project_id is None:
        raise RetrievalIdentityError("A valid canonical project UUID is required")
    query = build_retrieval_query(title, records)
    retrieved = await retriever.retrieve(query, project_id)
    return fit_reference_context(tuple(retrieved.memories), limits)
