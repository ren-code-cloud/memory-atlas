from __future__ import annotations

from dataclasses import dataclass
from typing import Literal, Protocol

RetrievalMatchType = Literal["exact", "lexical", "semantic", "hybrid"]
ReferenceContextRole = Literal["reference_context"]


@dataclass(frozen=True, slots=True)
class RetrievedMemorySource:
    id: str
    kind: str
    role: str
    session_id: str | None = None
    record_id: str | None = None
    external_ref: str | None = None
    excerpt: str | None = None
    note: str | None = None


@dataclass(frozen=True, slots=True)
class RetrievedMemory:
    memory_id: str
    context_role: ReferenceContextRole
    type: str
    scope: str
    project_id: str
    feature_ids: tuple[str, ...]
    title: str
    content: str
    summary: str
    tags: tuple[str, ...]
    importance: str
    confidence: float
    status: str
    origin: str
    corpus: str | None
    sources: tuple[RetrievedMemorySource, ...]
    created_at: str
    updated_at: str
    knowledge_effective_at: str | None = None
    score: float | None = None
    match_type: RetrievalMatchType | None = None
    similarity: float | None = None
    embedding_provider: str | None = None
    embedding_model: str | None = None
    duplicate_results_collapsed: int = 0


@dataclass(frozen=True, slots=True)
class RetrievalResult:
    query: str
    memories: tuple[RetrievedMemory, ...]
    count: int
    lexical_candidates: int
    semantic_candidates: int
    duplicates_collapsed: int
    min_similarity_floor: float
    provider: str
    model: str
    duration_ms: int


class RetrievalPort(Protocol):
    """Read-only reference-memory retrieval owned by the Rust core."""

    async def retrieve(self, query: str, project_id: str | None) -> RetrievalResult: ...
