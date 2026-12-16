from __future__ import annotations

import secrets
from typing import Annotated

from fastapi import Depends
from fastapi.security import HTTPAuthorizationCredentials, HTTPBearer

from .errors import ApiError

_bearer_scheme = HTTPBearer(auto_error=False)
BearerCredentials = Annotated[
    HTTPAuthorizationCredentials | None,
    Depends(_bearer_scheme),
]


class BearerAuth:
    def __init__(self, token: str) -> None:
        self._token = token

    async def __call__(self, credentials: BearerCredentials) -> None:
        if credentials is None or credentials.scheme.lower() != "bearer":
            raise ApiError(401, "unauthorized", "Missing or invalid bearer token")
        if not secrets.compare_digest(credentials.credentials, self._token):
            raise ApiError(401, "unauthorized", "Missing or invalid bearer token")
