from __future__ import annotations

from typing import Literal

from fastapi import Request
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse

from ..schemas.ai_contract import Error, ErrorEnvelope

ErrorCode = Literal[
    "invalid_request",
    "unauthorized",
    "payload_too_large",
    "invalid_model_output",
    "provider_rate_limited",
    "provider_unavailable",
    "provider_timeout",
    "internal_error",
]

RETRYABLE: dict[ErrorCode, bool] = {
    "invalid_request": False,
    "unauthorized": False,
    "payload_too_large": False,
    "invalid_model_output": False,
    "provider_rate_limited": True,
    "provider_unavailable": True,
    "provider_timeout": True,
    "internal_error": True,
}


class ApiError(Exception):
    def __init__(
        self,
        status_code: int,
        code: ErrorCode,
        message: str,
        *,
        request_id: str | None = None,
    ) -> None:
        super().__init__(message)
        self.status_code = status_code
        self.code = code
        self.message = message
        self.request_id = request_id


def error_response(
    status_code: int,
    code: ErrorCode,
    message: str,
    *,
    request_id: str | None = None,
) -> JSONResponse:
    envelope = ErrorEnvelope(
        error=Error(
            code=code,
            message=message,
            retryable=RETRYABLE[code],
            requestId=request_id,
        )
    )
    return JSONResponse(
        status_code=status_code,
        content=envelope.model_dump(mode="json", exclude_none=True),
    )


def _is_budget_error(exc: RequestValidationError) -> bool:
    for error in exc.errors():
        location = error.get("loc", ())
        error_type = error.get("type", "")
        if location[:2] == ("body", "records"):
            if error_type == "too_long":
                return True
            if len(location) >= 4 and location[3] == "content" and error_type == "string_too_long":
                return True
    return False


async def api_error_handler(_request: Request, exc: Exception) -> JSONResponse:
    if isinstance(exc, ApiError):
        return error_response(
            exc.status_code,
            exc.code,
            exc.message,
            request_id=exc.request_id,
        )
    return error_response(500, "internal_error", "Internal error")


async def request_validation_error_handler(
    _request: Request,
    exc: Exception,
) -> JSONResponse:
    if isinstance(exc, RequestValidationError) and _is_budget_error(exc):
        return error_response(413, "payload_too_large", "Request exceeds the contract budget")
    return error_response(400, "invalid_request", "Invalid request")
