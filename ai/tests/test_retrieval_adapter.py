from __future__ import annotations

import json
from collections.abc import Callable
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from typing import Any

import httpx
import pytest
from pydantic import SecretStr, ValidationError

from memory_atlas_ai.config import Settings
from memory_atlas_ai.retrieval import (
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
    RustRetriever,
    bound_query_utf16,
    utf16_length,
)

PROJECT_ID = "0190c0e0-0000-7000-8000-00000000000a"
OTHER_PROJECT_ID = "0190c0e0-0000-7000-8000-00000000000b"
CORE_TOKEN = "core-retrieval-token"


def make_settings(**overrides: Any) -> Settings:
    values: dict[str, Any] = {
        "internal_token": SecretStr("worker-token"),
        "retrieval_enabled": True,
        "core_base_url": "http://127.0.0.1:4310",
        "core_api_token": SecretStr(CORE_TOKEN),
        "retrieval_result_limit": 3,
        "retrieval_max_response_bytes": 1_000_000,
    }
    values.update(overrides)
    return Settings(**values)


def memory(
    memory_id: str = "0190c0e0-0000-7000-8000-000000000001",
    *,
    scope: str = "project",
    project_id: str | None = PROJECT_ID,
    status: str = "active",
    corpus: str | None = "canonical",
) -> dict[str, object]:
    source: dict[str, object] = {
        "id": "0190c0e0-0000-7000-8000-00000000000d",
        "kind": "human_entry",
        "role": "supporting",
    }
    return {
        "id": memory_id,
        "type": "lesson",
        "scope": scope,
        "projectId": project_id,
        "featureIds": [],
        "title": "Bounded retrieval",
        "content": "Retrieved canonical reference content.",
        "summary": "Retrieved canonical reference summary.",
        "tags": ["retrieval"],
        "importance": "medium",
        "confidence": 0.9,
        "status": status,
        "origin": "human",
        "corpus": corpus,
        "sources": [source],
        "createdAt": "2026-10-01T00:00:00.000Z",
        "updatedAt": "2026-10-01T00:00:00.000Z",
    }


def result(
    query: str,
    *,
    scope: str = "project",
    project_id: str | None = PROJECT_ID,
    status: str = "active",
    corpus: str | None = "canonical",
) -> dict[str, object]:
    return {
        "memory": memory(scope=scope, project_id=project_id, status=status, corpus=corpus),
        "score": 0.5,
        "matchType": "hybrid",
        "similarity": 0.5,
        "embedding": {"provider": "mock", "model": "mock-deterministic-v1"},
        "duplicateResultsCollapsed": 0,
    }


def response(
    query: str,
    *,
    results: list[dict[str, object]] | None = None,
    count: int | None = None,
) -> bytes:
    actual_results = [] if results is None else results
    actual_count = len(actual_results) if count is None else count
    payload = {
        "query": query,
        "results": actual_results,
        "meta": {
            "count": actual_count,
            "lexicalCandidates": 0,
            "semanticCandidates": 0,
            "duplicatesCollapsed": 0,
            "minSimilarityFloor": 0.3,
            "provider": "mock",
            "model": "mock-deterministic-v1",
            "durationMs": 1,
        },
    }
    return json.dumps(payload).encode("utf-8")


def transport_from(
    handler: Callable[[httpx.Request], httpx.Response],
) -> tuple[httpx.MockTransport, dict[str, Any]]:
    captured: dict[str, Any] = {}

    def wrapped(request: httpx.Request) -> httpx.Response:
        captured["request"] = request
        captured["calls"] = captured.get("calls", 0) + 1
        return handler(request)

    return httpx.MockTransport(wrapped), captured


def static_response(payload: bytes) -> Callable[[httpx.Request], httpx.Response]:
    def handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(200, content=payload)

    return handler


async def test_retrieval_is_disabled_by_default() -> None:
    settings = Settings(internal_token=SecretStr("worker-token"))
    assert settings.retrieval_enabled is False
    with pytest.raises(RetrievalConfigurationError):
        RustRetriever(settings)


async def test_enabled_retrieval_requires_core_url_and_token() -> None:
    with pytest.raises(ValidationError):
        make_settings(core_base_url=None)
    with pytest.raises(ValidationError):
        make_settings(core_api_token=SecretStr(""))


async def test_enabled_retrieval_rejects_invalid_core_url() -> None:
    with pytest.raises(ValidationError):
        make_settings(core_base_url="not-a-url")
    with pytest.raises(ValidationError):
        make_settings(core_base_url="ftp://127.0.0.1")
    with pytest.raises(ValidationError):
        make_settings(core_base_url="http://user:password@127.0.0.1")


async def test_retrieval_result_limit_is_bounded() -> None:
    with pytest.raises(ValidationError):
        make_settings(retrieval_result_limit=0)
    with pytest.raises(ValidationError):
        make_settings(retrieval_result_limit=51)
    assert make_settings(retrieval_result_limit=50).retrieval_result_limit == 50


async def test_adapter_sends_exact_project_active_canonical_request() -> None:
    response_body = response("database architecture")
    transport, captured = transport_from(lambda request: httpx.Response(200, content=response_body))
    retriever = RustRetriever(make_settings(), transport=transport)
    await retriever.retrieve("database architecture", PROJECT_ID)
    request = captured["request"]
    payload = json.loads(request.content)
    assert request.url.path == "/api/memories/search"
    assert payload == {
        "query": "database architecture",
        "limit": 3,
        "projectId": PROJECT_ID,
        "scope": "project",
        "statuses": ["active"],
        "corpus": "canonical",
    }


async def test_adapter_loopback_http_with_rust_wire_response() -> None:
    captured: dict[str, object] = {}

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            captured["path"] = self.path
            captured["authorization"] = self.headers.get("Authorization")
            request_body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            request_payload = json.loads(request_body)
            captured["payload"] = request_payload
            query = request_payload["query"]
            response_body = response(query, results=[result(query)])
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(response_body)))
            self.end_headers()
            self.wfile.write(response_body)

        def log_message(self, _format: str, *_args: object) -> None:
            return

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        base_url = f"http://127.0.0.1:{server.server_port}"
        retriever = RustRetriever(make_settings(core_base_url=base_url))
        outcome = await retriever.retrieve("database architecture", PROJECT_ID)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)

    assert not thread.is_alive()
    assert captured["path"] == "/api/memories/search"
    assert captured["authorization"] == f"Bearer {CORE_TOKEN}"
    assert captured["payload"] == {
        "query": "database architecture",
        "limit": 3,
        "projectId": PROJECT_ID,
        "scope": "project",
        "statuses": ["active"],
        "corpus": "canonical",
    }
    assert outcome.count == 1
    assert outcome.memories[0].project_id == PROJECT_ID
    assert outcome.memories[0].scope == "project"
    assert outcome.memories[0].status == "active"
    assert outcome.memories[0].corpus == "canonical"


@pytest.mark.parametrize("project_id", [None, "", "not-a-uuid", OTHER_PROJECT_ID[:-1]])
async def test_missing_or_malformed_project_identity_fails_closed(project_id: str | None) -> None:
    transport, captured = transport_from(
        lambda request: httpx.Response(200, content=response("query"))
    )
    retriever = RustRetriever(make_settings(), transport=transport)
    with pytest.raises(RetrievalIdentityError):
        await retriever.retrieve("query", project_id)
    assert captured == {}


async def test_adapter_redacts_query_before_sending() -> None:
    transport, captured = transport_from(
        lambda request: httpx.Response(200, content=response("[REDACTED] database"))
    )
    retriever = RustRetriever(make_settings(), transport=transport)
    await retriever.retrieve("Bearer supersecrettoken12345 database", PROJECT_ID)
    payload = json.loads(captured["request"].content)
    assert "supersecrettoken12345" not in payload["query"]
    assert payload["query"] == "[REDACTED] database"


def test_query_length_uses_utf16_units() -> None:
    assert bound_query_utf16(" x ".replace("x", "x" * 600)) == "x" * 512
    assert utf16_length(bound_query_utf16("x" * 600)) == 512
    emoji = "\U0001f600"
    assert utf16_length(bound_query_utf16(emoji * 300)) == 512
    assert utf16_length(bound_query_utf16("x" * 512)) == 512


async def test_valid_empty_retrieval_is_successful() -> None:
    query = "database architecture"
    transport, captured = transport_from(
        lambda request: httpx.Response(200, content=response(query, results=[]))
    )
    retriever = RustRetriever(make_settings(), transport=transport)
    outcome = await retriever.retrieve(query, PROJECT_ID)
    assert outcome.memories == ()
    assert outcome.count == 0
    assert captured["calls"] == 1


async def test_adapter_returns_reference_context() -> None:
    transport, _ = transport_from(
        lambda request: httpx.Response(
            200,
            content=response("database architecture", results=[result("database architecture")]),
        )
    )
    retriever = RustRetriever(make_settings(), transport=transport)
    outcome = await retriever.retrieve("database architecture", PROJECT_ID)
    assert outcome.count == 1
    memory = outcome.memories[0]
    assert memory.context_role == "reference_context"
    assert memory.project_id == PROJECT_ID
    assert memory.scope == "project"
    assert memory.status == "active"
    assert memory.corpus == "canonical"
    assert memory.sources[0].id == "0190c0e0-0000-7000-8000-00000000000d"


async def test_result_count_is_bounded() -> None:
    query = "database architecture"
    duplicate = result(query)
    oversized = response(query, results=[duplicate, duplicate])
    transport, _ = transport_from(lambda request: httpx.Response(200, content=oversized))
    retriever = RustRetriever(
        make_settings(retrieval_result_limit=1),
        transport=transport,
    )
    with pytest.raises(RetrievalMalformedResponseError):
        await retriever.retrieve(query, PROJECT_ID)


@pytest.mark.parametrize(
    ("status_code", "expected_error"),
    [
        (400, RetrievalRequestError),
        (401, RetrievalAuthenticationError),
        (404, RetrievalUnknownProjectError),
        (429, RetrievalRateLimitedError),
        (500, RetrievalInfrastructureError),
        (502, RetrievalUnavailableError),
        (504, RetrievalTimeoutError),
    ],
)
async def test_http_error_statuses_do_not_fall_back(
    status_code: int,
    expected_error: type[Exception],
) -> None:
    transport, captured = transport_from(
        lambda request: httpx.Response(status_code, content=b'{"error":"x"}')
    )
    retriever = RustRetriever(make_settings(), transport=transport)
    with pytest.raises(expected_error):
        await retriever.retrieve("database", PROJECT_ID)
    assert captured["calls"] == 1


async def test_unknown_project_is_explicit_not_found() -> None:
    transport, captured = transport_from(lambda request: httpx.Response(404))
    retriever = RustRetriever(make_settings(), transport=transport)
    with pytest.raises(RetrievalUnknownProjectError):
        await retriever.retrieve("database", PROJECT_ID)
    assert captured["calls"] == 1


async def test_timeout_and_connection_errors_are_distinct() -> None:
    def timeout_handler(request: httpx.Request) -> httpx.Response:
        raise httpx.ReadTimeout("timed out", request=request)

    def connection_handler(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("connection failed", request=request)

    timeout_transport, _ = transport_from(timeout_handler)
    connection_transport, _ = transport_from(connection_handler)
    retriever = RustRetriever(make_settings(), transport=timeout_transport)
    with pytest.raises(RetrievalTimeoutError):
        await retriever.retrieve("database", PROJECT_ID)
    retriever = RustRetriever(make_settings(), transport=connection_transport)
    with pytest.raises(RetrievalUnavailableError):
        await retriever.retrieve("database", PROJECT_ID)


async def test_malformed_json_is_not_empty_success() -> None:
    transport, captured = transport_from(lambda request: httpx.Response(200, content=b"not-json"))
    retriever = RustRetriever(make_settings(), transport=transport)
    with pytest.raises(RetrievalMalformedResponseError):
        await retriever.retrieve("database", PROJECT_ID)
    assert captured["calls"] == 1


async def test_invalid_response_schema_is_not_empty_success() -> None:
    query = "database architecture"
    invalid_payloads = [
        b"[]",
        json.dumps({"query": query}).encode(),
        response(query, count=1),
        response(query, results=[result(query)], count=2),
        json.dumps({**json.loads(response(query)), "query": "different"}).encode(),
    ]
    for invalid_payload in invalid_payloads:
        transport, _ = transport_from(static_response(invalid_payload))
        retriever = RustRetriever(make_settings(), transport=transport)
        with pytest.raises(RetrievalMalformedResponseError):
            await retriever.retrieve(query, PROJECT_ID)


@pytest.mark.parametrize(
    "memory_result",
    [
        result("database", scope="global", project_id=None),
        result("database", project_id=OTHER_PROJECT_ID),
        result("database", status="archived"),
        result("database", corpus="fixture"),
    ],
)
async def test_out_of_scope_response_memories_are_rejected(
    memory_result: dict[str, object],
) -> None:
    query = "database"
    payload = response(query, results=[memory_result])
    transport, _ = transport_from(lambda request: httpx.Response(200, content=payload))
    retriever = RustRetriever(make_settings(), transport=transport)
    with pytest.raises(RetrievalMalformedResponseError):
        await retriever.retrieve(query, PROJECT_ID)


async def test_oversized_response_is_rejected() -> None:
    query = "database"
    payload = response(query, results=[])
    transport, _ = transport_from(lambda request: httpx.Response(200, content=payload))
    retriever = RustRetriever(
        make_settings(retrieval_max_response_bytes=10),
        transport=transport,
    )
    with pytest.raises(RetrievalResponseTooLargeError):
        await retriever.retrieve(query, PROJECT_ID)


async def test_errors_do_not_expose_the_core_token(
    caplog: pytest.LogCaptureFixture,
) -> None:
    transport, _ = transport_from(lambda request: httpx.Response(401))
    retriever = RustRetriever(make_settings(), transport=transport)
    with pytest.raises(RetrievalAuthenticationError) as exc_info:
        await retriever.retrieve("database", PROJECT_ID)
    assert CORE_TOKEN not in str(exc_info.value)
    assert CORE_TOKEN not in caplog.text
