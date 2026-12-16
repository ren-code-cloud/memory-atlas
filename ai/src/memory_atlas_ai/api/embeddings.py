from __future__ import annotations

import logging
import time

from fastapi import APIRouter, Depends

from ..llm.embeddings import EmbeddingProvider
from ..llm.errors import (
    ProviderError,
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)
from ..schemas.embeddings import EmbeddingsRequest, EmbeddingsResponse
from .errors import ApiError
from .security import BearerAuth

logger = logging.getLogger(__name__)


def build_embeddings_router(
    auth: BearerAuth,
    provider: EmbeddingProvider,
) -> APIRouter:
    router = APIRouter()

    @router.post(
        "/v1/embeddings",
        response_model=EmbeddingsResponse,
        response_model_exclude_none=True,
        operation_id="createEmbeddings",
        tags=["embeddings"],
        dependencies=[Depends(auth)],
    )
    async def create_embeddings(request: EmbeddingsRequest) -> EmbeddingsResponse:
        started = time.perf_counter()
        try:
            result = await provider.embed(request.inputs)
        except ProviderError as exc:
            api_error = _embedding_api_error(exc)
            logger.warning(
                "embedding_failed inputs=%d error_code=%s provider=%s",
                len(request.inputs),
                api_error.code,
                provider.identity.name,
            )
            raise api_error from exc
        duration_ms = max(0, int((time.perf_counter() - started) * 1000))
        logger.info(
            "embedding_completed inputs=%d dimensions=%d provider=%s model=%s duration_ms=%d",
            len(request.inputs),
            result.dimensions,
            provider.identity.name,
            result.model,
            duration_ms,
        )
        return EmbeddingsResponse(
            model=result.model,
            dimensions=result.dimensions,
            vectors=[list(vector) for vector in result.vectors],
            durationMs=duration_ms,
        )

    return router


def _embedding_api_error(error: ProviderError) -> ApiError:
    if isinstance(error, ProviderMalformedOutput):
        return ApiError(422, "invalid_model_output", "Provider output was invalid")
    if isinstance(error, ProviderRateLimited):
        return ApiError(429, "provider_rate_limited", "Provider rate limit reached")
    if isinstance(error, ProviderTimeout):
        return ApiError(504, "provider_timeout", "Provider timed out")
    if isinstance(error, ProviderUnavailable):
        return ApiError(503, "provider_unavailable", "Provider unavailable")
    return ApiError(503, "provider_unavailable", "Provider unavailable")
