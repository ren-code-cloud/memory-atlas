from __future__ import annotations

import logging
from collections.abc import Awaitable, Callable

from fastapi import FastAPI, Request, Response
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse

from ..config import Settings, get_settings
from ..graphs.session_understanding import SessionUnderstandingWorkflow
from ..llm.embeddings import build_embedding_provider
from ..llm.provider import UnderstandingProvider
from ..llm.router import build_router
from ..observability import configure_logging
from ..retrieval import RustRetriever
from ..retrieval.port import RetrievalPort
from ..retrieval.reference_context import ReferenceContextLimits
from ..schemas.ai_contract import HealthResponse, ReadinessResponse
from .embeddings import build_embeddings_router
from .errors import (
    ApiError,
    api_error_handler,
    error_response,
    request_validation_error_handler,
)
from .routes import build_understanding_router
from .security import BearerAuth

logger = logging.getLogger(__name__)


def create_app(
    settings: Settings | None = None,
    provider: UnderstandingProvider | None = None,
    *,
    retriever: RetrievalPort | None = None,
) -> FastAPI:
    resolved = settings or get_settings()
    configure_logging(resolved.log_level)
    selected = provider or build_router(resolved)
    embedding_provider = build_embedding_provider(
        resolved.embedding_provider,
        base_url=resolved.ollama_base_url,
        model=resolved.ollama_embedding_model,
        timeout_ms=resolved.embedding_timeout_ms,
    )
    auth = BearerAuth(resolved.internal_token.get_secret_value())
    effective_retriever = retriever if resolved.retrieval_enabled else None
    if effective_retriever is None and resolved.retrieval_enabled:
        effective_retriever = RustRetriever(resolved)
    reference_limits = ReferenceContextLimits(
        max_items=resolved.reference_context_max_items,
        max_chars_per_item=resolved.reference_context_max_chars_per_item,
        max_total_chars=resolved.reference_context_max_total_chars,
    )
    workflow = SessionUnderstandingWorkflow(
        selected,
        resolved.prompt_version,
        resolved.request_timeout_ms,
        retriever=effective_retriever,
        reference_limits=reference_limits,
    )

    app = FastAPI(
        title="Memory Atlas AI Worker",
        version="0.1.0",
        docs_url=None,
        redoc_url=None,
        openapi_url=None,
    )
    app.state.settings = resolved
    app.state.provider = selected
    app.state.embedding_provider = embedding_provider
    app.state.auth = auth
    app.state.workflow = workflow
    app.add_exception_handler(ApiError, api_error_handler)
    app.add_exception_handler(RequestValidationError, request_validation_error_handler)
    app.include_router(build_understanding_router(auth, workflow))
    app.include_router(build_embeddings_router(auth, embedding_provider))

    @app.middleware("http")
    async def catch_unexpected_errors(
        _request: Request,
        call_next: Callable[[Request], Awaitable[Response]],
    ) -> Response:
        try:
            return await call_next(_request)
        except Exception as exc:
            logger.error("unhandled_error error_type=%s", type(exc).__name__)
            return error_response(500, "internal_error", "Internal error")

    @app.get(
        "/healthz",
        tags=["health"],
        response_model=HealthResponse,
        operation_id="healthz",
    )
    async def healthz() -> HealthResponse:
        return HealthResponse(status="ok")

    @app.get(
        "/readyz",
        tags=["health"],
        response_model=ReadinessResponse,
        operation_id="readyz",
    )
    async def readyz() -> Response:
        if not selected.ready:
            response = ReadinessResponse(
                status="not_ready",
                provider=selected.identity.name,
                reason="provider is not ready",
            )
            return JSONResponse(
                status_code=503,
                content=response.model_dump(mode="json", exclude_none=True),
            )
        response = ReadinessResponse(
            status="ready",
            provider=selected.identity.name,
        )
        return JSONResponse(
            status_code=200,
            content=response.model_dump(mode="json", exclude_none=True),
        )

    return app
