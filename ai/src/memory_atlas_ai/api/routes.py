from __future__ import annotations

import logging

from fastapi import APIRouter, Depends

from ..graphs.session_understanding import SessionUnderstandingWorkflow
from ..llm.errors import (
    ProviderError,
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)
from ..retrieval.errors import (
    RetrievalAuthenticationError,
    RetrievalError,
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
from ..schemas.ai_contract import SessionUnderstandingRequest, SessionUnderstandingResponse
from .errors import ApiError
from .request_validation import (
    RequestBudgetExceeded,
    RequestOrderInvalid,
    validate_understanding_request,
)
from .security import BearerAuth

logger = logging.getLogger(__name__)


def build_understanding_router(
    auth: BearerAuth,
    workflow: SessionUnderstandingWorkflow,
) -> APIRouter:
    router = APIRouter()

    @router.post(
        "/v1/session-understanding/proposals",
        response_model=SessionUnderstandingResponse,
        response_model_exclude_none=True,
        operation_id="proposeSessionTopics",
        tags=["understanding"],
        dependencies=[Depends(auth)],
    )
    async def propose_session_topics(
        request: SessionUnderstandingRequest,
    ) -> SessionUnderstandingResponse:
        try:
            validate_understanding_request(request)
            response = await workflow.run(request)
        except RequestBudgetExceeded as exc:
            raise ApiError(
                413,
                "payload_too_large",
                "Request exceeds the contract budget",
                request_id=request.requestId,
            ) from exc
        except RequestOrderInvalid as exc:
            raise ApiError(
                400,
                "invalid_request",
                "Records must have unique, strictly increasing sequences",
                request_id=request.requestId,
            ) from exc
        except ProviderError as exc:
            api_error = _provider_api_error(exc, request.requestId)
            logger.warning(
                "session_understanding_failed request_id=%s session_id=%s error_code=%s",
                request.requestId,
                request.session.sessionId,
                api_error.code,
            )
            raise api_error from exc
        except RetrievalError as exc:
            api_error = _retrieval_api_error(exc, request.requestId)
            logger.warning(
                "retrieval_failed request_id=%s session_id=%s error_code=%s",
                request.requestId,
                request.session.sessionId,
                api_error.code,
            )
            raise api_error from exc

        logger.info(
            "session_understanding_completed request_id=%s session_id=%s records=%d "
            "topics=%d provider=%s model=%s prompt_version=%s duration_ms=%d",
            request.requestId,
            request.session.sessionId,
            len(request.records),
            len(response.topics),
            response.meta.provider,
            response.meta.model or "unknown",
            response.meta.promptVersion,
            response.meta.durationMs,
        )
        return response

    return router


def _retrieval_api_error(error: RetrievalError, request_id: str) -> ApiError:
    if isinstance(
        error,
        (RetrievalIdentityError, RetrievalRequestError, RetrievalUnknownProjectError),
    ):
        return ApiError(
            400,
            "invalid_request",
            "Retrieval request was rejected",
            request_id=request_id,
        )
    if isinstance(error, RetrievalAuthenticationError):
        return ApiError(
            401,
            "unauthorized",
            "Retrieval authentication failed",
            request_id=request_id,
        )
    if isinstance(error, RetrievalRateLimitedError):
        return ApiError(
            429,
            "provider_rate_limited",
            "Retrieval rate limit was reached",
            request_id=request_id,
        )
    if isinstance(error, RetrievalTimeoutError):
        return ApiError(
            504,
            "provider_timeout",
            "Retrieval timed out",
            request_id=request_id,
        )
    if isinstance(
        error,
        (
            RetrievalUnavailableError,
            RetrievalMalformedResponseError,
            RetrievalResponseTooLargeError,
        ),
    ):
        return ApiError(
            503,
            "provider_unavailable",
            "Retrieval service could not complete the request",
            request_id=request_id,
        )
    if isinstance(error, RetrievalInfrastructureError):
        return ApiError(
            500,
            "internal_error",
            "Retrieval service failed",
            request_id=request_id,
        )
    return ApiError(
        500,
        "internal_error",
        "Retrieval failed",
        request_id=request_id,
    )


def _provider_api_error(error: ProviderError, request_id: str) -> ApiError:
    if isinstance(error, ProviderMalformedOutput):
        return ApiError(
            422,
            "invalid_model_output",
            "Provider output was invalid",
            request_id=request_id,
        )
    if isinstance(error, ProviderRateLimited):
        return ApiError(
            429,
            "provider_rate_limited",
            "Provider rate limit reached",
            request_id=request_id,
        )
    if isinstance(error, ProviderTimeout):
        return ApiError(
            504,
            "provider_timeout",
            "Provider timed out",
            request_id=request_id,
        )
    if isinstance(error, ProviderUnavailable):
        return ApiError(
            503,
            "provider_unavailable",
            "Provider unavailable",
            request_id=request_id,
        )
    return ApiError(
        503,
        "provider_unavailable",
        "Provider unavailable",
        request_id=request_id,
    )
