from __future__ import annotations

import json
import math
import re
from typing import cast

import httpx

from ..config import Settings
from .errors import (
    RetrievalAuthenticationError,
    RetrievalConfigurationError,
    RetrievalIdentityError,
    RetrievalInfrastructureError,
    RetrievalMalformedResponseError,
    RetrievalRateLimitedError,
    RetrievalRequestError,
    RetrievalResponseTooLargeError,
    RetrievalTimeoutError,
    RetrievalUnavailableError,
    RetrievalUnknownProjectError,
)
from .port import RetrievalMatchType, RetrievalResult, RetrievedMemory, RetrievedMemorySource

_MAX_QUERY_UTF16_UNITS = 512
_UUID_PATTERN = r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"
_MATCH_TYPES = {"exact", "lexical", "semantic", "hybrid"}


def utf16_length(value: str) -> int:
    return len(value.encode("utf-16-le")) // 2


def bound_query_utf16(value: str, limit: int = _MAX_QUERY_UTF16_UNITS) -> str:
    trimmed = value.strip()
    if utf16_length(trimmed) <= limit:
        return trimmed
    bounded: list[str] = []
    used = 0
    for character in trimmed:
        width = utf16_length(character)
        if used + width > limit:
            break
        bounded.append(character)
        used += width
    return "".join(bounded)


class RustRetriever:
    def __init__(
        self,
        settings: Settings,
        *,
        transport: httpx.AsyncBaseTransport | None = None,
    ) -> None:
        if not settings.retrieval_enabled:
            raise RetrievalConfigurationError("Retrieval is disabled")
        if not settings.core_base_url:
            raise RetrievalConfigurationError("Core base URL is required when retrieval is enabled")
        api_token = settings.core_api_token.get_secret_value()
        if not api_token:
            raise RetrievalConfigurationError(
                "Core API token is required when retrieval is enabled"
            )
        self._base_url = settings.core_base_url.rstrip("/")
        self._api_token = api_token
        self._timeout_seconds = settings.retrieval_timeout_ms / 1000
        self._result_limit = settings.retrieval_result_limit
        self._max_response_bytes = settings.retrieval_max_response_bytes
        self._transport = transport

    async def retrieve(self, query: str, project_id: str | None) -> RetrievalResult:
        from ..nodes.redact import redact_text

        if project_id is None or not re.fullmatch(_UUID_PATTERN, project_id):
            raise RetrievalIdentityError("A valid canonical project UUID is required")
        redacted_query, _changed = redact_text(query)
        bounded_query = bound_query_utf16(redacted_query)
        if not bounded_query:
            raise RetrievalRequestError("Retrieval query must not be empty")
        payload = {
            "query": bounded_query,
            "limit": self._result_limit,
            "projectId": project_id,
            "scope": "project",
            "statuses": ["active"],
            "corpus": "canonical",
        }
        headers = {"Authorization": f"Bearer {self._api_token}"}
        try:
            async with (
                httpx.AsyncClient(
                    base_url=self._base_url,
                    timeout=self._timeout_seconds,
                    transport=self._transport,
                    follow_redirects=False,
                ) as client,
                client.stream(
                    "POST",
                    "/api/memories/search",
                    json=payload,
                    headers=headers,
                ) as response,
            ):
                if response.status_code != 200:
                    _raise_http_error(response.status_code)
                content_length = response.headers.get("content-length")
                if content_length is not None:
                    try:
                        if int(content_length) > self._max_response_bytes:
                            raise RetrievalResponseTooLargeError("Retrieval response is too large")
                    except ValueError as exc:
                        raise RetrievalMalformedResponseError(
                            "Retrieval response has an invalid length"
                        ) from exc
                chunks: list[bytes] = []
                received = 0
                async for chunk in response.aiter_bytes():
                    received += len(chunk)
                    if received > self._max_response_bytes:
                        raise RetrievalResponseTooLargeError("Retrieval response is too large")
                    chunks.append(chunk)
        except httpx.TimeoutException as exc:
            raise RetrievalTimeoutError("Retrieval request timed out") from exc
        except httpx.RequestError as exc:
            raise RetrievalUnavailableError("Retrieval service could not be reached") from exc
        raw_response = b"".join(chunks)
        return self._parse_response(raw_response, bounded_query, project_id)

    def _parse_response(self, raw_response: bytes, query: str, project_id: str) -> RetrievalResult:
        try:
            payload = json.loads(raw_response.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise RetrievalMalformedResponseError("Retrieval response is not valid JSON") from exc
        if not isinstance(payload, dict):
            raise RetrievalMalformedResponseError("Retrieval response must be an object")
        response_query = _required_str(payload, "query")
        if response_query != query:
            raise RetrievalMalformedResponseError(
                "Retrieval response query does not match the request"
            )
        raw_results = payload.get("results")
        if not isinstance(raw_results, list) or len(raw_results) > self._result_limit:
            raise RetrievalMalformedResponseError("Retrieval response has an invalid results array")
        meta = _required_object(payload, "meta")
        count = _required_int(meta, "count")
        if count != len(raw_results) or count > self._result_limit:
            raise RetrievalMalformedResponseError("Retrieval response count does not match results")
        lexical_candidates = _required_int(meta, "lexicalCandidates")
        semantic_candidates = _required_int(meta, "semanticCandidates")
        duplicates_collapsed = _required_int(meta, "duplicatesCollapsed")
        min_similarity_floor = _required_float(meta, "minSimilarityFloor")
        provider = _required_str(meta, "provider")
        model = _required_str(meta, "model")
        duration_ms = _required_int(meta, "durationMs")
        memories = tuple(self._parse_result(result, project_id) for result in raw_results)
        return RetrievalResult(
            query=query,
            memories=memories,
            count=count,
            lexical_candidates=lexical_candidates,
            semantic_candidates=semantic_candidates,
            duplicates_collapsed=duplicates_collapsed,
            min_similarity_floor=min_similarity_floor,
            provider=provider,
            model=model,
            duration_ms=duration_ms,
        )

    def _parse_result(self, result: object, project_id: str) -> RetrievedMemory:
        if not isinstance(result, dict):
            raise RetrievalMalformedResponseError("Retrieval result must be an object")
        memory = _required_object(result, "memory")
        memory_id = _required_uuid(memory, "id")
        scope = _required_str(memory, "scope")
        response_project_id = _optional_uuid(memory, "projectId")
        if scope != "project" or response_project_id != project_id:
            raise RetrievalMalformedResponseError(
                "Retrieval response contains a memory outside the requested project"
            )
        status = _required_str(memory, "status")
        if status != "active":
            raise RetrievalMalformedResponseError("Retrieval response contains a non-active memory")
        corpus = _optional_str(memory, "corpus")
        if corpus is not None and corpus != "canonical":
            raise RetrievalMalformedResponseError(
                "Retrieval response contains non-canonical memory"
            )
        match_type = _required_str(result, "matchType")
        if match_type not in _MATCH_TYPES:
            raise RetrievalMalformedResponseError("Retrieval response has an invalid match type")
        raw_sources = memory.get("sources")
        if not isinstance(raw_sources, list):
            raise RetrievalMalformedResponseError("Retrieval memory has an invalid sources array")
        sources = tuple(_parse_source(source) for source in raw_sources)
        raw_feature_ids = memory.get("featureIds")
        if not isinstance(raw_feature_ids, list) or not all(
            isinstance(value, str) for value in raw_feature_ids
        ):
            raise RetrievalMalformedResponseError("Retrieval memory has invalid feature ids")
        raw_tags = memory.get("tags")
        if not isinstance(raw_tags, list) or not all(isinstance(value, str) for value in raw_tags):
            raise RetrievalMalformedResponseError("Retrieval memory has invalid tags")
        similarity = _optional_float(result, "similarity")
        embedding = result.get("embedding")
        embedding_provider = None
        embedding_model = None
        if embedding is not None:
            if not isinstance(embedding, dict):
                raise RetrievalMalformedResponseError(
                    "Retrieval embedding identity must be an object"
                )
            embedding_provider = _required_str(embedding, "provider")
            embedding_model = _required_str(embedding, "model")
        return RetrievedMemory(
            memory_id=memory_id,
            context_role="reference_context",
            type=_required_str(memory, "type"),
            scope=scope,
            project_id=response_project_id,
            feature_ids=tuple(raw_feature_ids),
            title=_required_str(memory, "title"),
            content=_required_str(memory, "content"),
            summary=_required_str(memory, "summary"),
            tags=tuple(raw_tags),
            importance=_required_str(memory, "importance"),
            confidence=_required_float(memory, "confidence"),
            status=status,
            origin=_required_str(memory, "origin"),
            corpus=corpus,
            sources=sources,
            created_at=_required_str(memory, "createdAt"),
            updated_at=_required_str(memory, "updatedAt"),
            knowledge_effective_at=_optional_str(memory, "knowledgeEffectiveAt"),
            score=_required_float(result, "score"),
            match_type=cast(RetrievalMatchType, match_type),
            similarity=similarity,
            embedding_provider=embedding_provider,
            embedding_model=embedding_model,
            duplicate_results_collapsed=_required_int(result, "duplicateResultsCollapsed"),
        )


def _parse_source(source: object) -> RetrievedMemorySource:
    if not isinstance(source, dict):
        raise RetrievalMalformedResponseError("Retrieval source must be an object")
    return RetrievedMemorySource(
        id=_required_uuid(source, "id"),
        kind=_required_str(source, "kind"),
        role=_required_str(source, "role"),
        session_id=_optional_uuid(source, "sessionId"),
        record_id=_optional_uuid(source, "recordId"),
        external_ref=_optional_str(source, "externalRef"),
        excerpt=_optional_str(source, "excerpt"),
        note=_optional_str(source, "note"),
    )


def _required_object(value: dict[str, object], key: str) -> dict[str, object]:
    entry = value.get(key)
    if not isinstance(entry, dict):
        raise RetrievalMalformedResponseError(f"Retrieval response is missing object field {key}")
    return entry


def _required_str(value: dict[str, object], key: str) -> str:
    entry = value.get(key)
    if not isinstance(entry, str):
        raise RetrievalMalformedResponseError(f"Retrieval response is missing string field {key}")
    return entry


def _optional_str(value: dict[str, object], key: str) -> str | None:
    entry = value.get(key)
    if entry is None:
        return None
    if not isinstance(entry, str):
        raise RetrievalMalformedResponseError(
            f"Retrieval response has invalid optional string field {key}"
        )
    return entry


def _required_int(value: dict[str, object], key: str) -> int:
    entry = value.get(key)
    if isinstance(entry, bool) or not isinstance(entry, int):
        raise RetrievalMalformedResponseError(f"Retrieval response is missing integer field {key}")
    return entry


def _required_float(value: dict[str, object], key: str) -> float:
    entry = value.get(key)
    if isinstance(entry, bool) or not isinstance(entry, (int, float)):
        raise RetrievalMalformedResponseError(f"Retrieval response is missing number field {key}")
    parsed = float(entry)
    if not math.isfinite(parsed):
        raise RetrievalMalformedResponseError(
            f"Retrieval response has non-finite number field {key}"
        )
    return parsed


def _optional_float(value: dict[str, object], key: str) -> float | None:
    if key not in value or value[key] is None:
        return None
    return _required_float(value, key)


def _required_uuid(value: dict[str, object], key: str) -> str:
    entry = _required_str(value, key)
    if not re.fullmatch(_UUID_PATTERN, entry):
        raise RetrievalMalformedResponseError(f"Retrieval response has invalid UUID field {key}")
    return entry


def _optional_uuid(value: dict[str, object], key: str) -> str | None:
    entry = _optional_str(value, key)
    if entry is None:
        return None
    if not re.fullmatch(_UUID_PATTERN, entry):
        raise RetrievalMalformedResponseError(
            f"Retrieval response has invalid optional UUID field {key}"
        )
    return entry


def _raise_http_error(status_code: int) -> None:
    if status_code == 400:
        raise RetrievalRequestError("Retrieval request was rejected")
    if status_code == 401:
        raise RetrievalAuthenticationError("Retrieval authentication failed")
    if status_code == 404:
        raise RetrievalUnknownProjectError("Requested project was not found")
    if status_code == 429:
        raise RetrievalRateLimitedError("Retrieval rate limit was reached")
    if status_code == 500:
        raise RetrievalInfrastructureError("Retrieval service failed")
    if status_code == 502:
        raise RetrievalUnavailableError("Retrieval service is unavailable")
    if status_code == 504:
        raise RetrievalTimeoutError("Retrieval service timed out")
    raise RetrievalInfrastructureError("Retrieval service returned an unexpected status")
