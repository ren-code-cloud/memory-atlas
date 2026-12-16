from __future__ import annotations

import pytest
from fastapi.security import HTTPAuthorizationCredentials

from memory_atlas_ai.api.errors import ApiError
from memory_atlas_ai.api.security import BearerAuth


@pytest.fixture
def auth() -> BearerAuth:
    return BearerAuth("test-token")


async def test_missing_credentials(auth: BearerAuth) -> None:
    with pytest.raises(ApiError) as error:
        await auth(None)
    assert error.value.status_code == 401
    assert error.value.code == "unauthorized"


async def test_wrong_credentials(auth: BearerAuth) -> None:
    credentials = HTTPAuthorizationCredentials(scheme="Bearer", credentials="wrong-token")
    with pytest.raises(ApiError) as error:
        await auth(credentials)
    assert error.value.status_code == 401
    assert error.value.code == "unauthorized"


async def test_wrong_scheme(auth: BearerAuth) -> None:
    credentials = HTTPAuthorizationCredentials(scheme="Basic", credentials="test-token")
    with pytest.raises(ApiError):
        await auth(credentials)


async def test_valid_credentials(auth: BearerAuth) -> None:
    credentials = HTTPAuthorizationCredentials(scheme="Bearer", credentials="test-token")
    await auth(credentials)
