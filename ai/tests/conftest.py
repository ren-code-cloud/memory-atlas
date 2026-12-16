from __future__ import annotations

from collections.abc import AsyncIterator

import pytest
import pytest_asyncio
from fastapi import FastAPI
from httpx import ASGITransport, AsyncClient
from pydantic import SecretStr

from memory_atlas_ai.api.app import create_app
from memory_atlas_ai.config import Settings
from memory_atlas_ai.llm.provider import FakeUnderstandingProvider


@pytest.fixture
def settings() -> Settings:
    return Settings(
        environment="test",
        host="127.0.0.1",
        port=4320,
        internal_token=SecretStr("test-token"),
        provider="fake",
        prompt_version="test-v1",
        request_timeout_ms=1000,
        log_level="WARNING",
    )


@pytest.fixture
def app(settings: Settings) -> FastAPI:
    return create_app(settings, FakeUnderstandingProvider())


@pytest.fixture
def auth_headers() -> dict[str, str]:
    return {"Authorization": "Bearer test-token"}


@pytest_asyncio.fixture
async def client(app: FastAPI) -> AsyncIterator[AsyncClient]:
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as http_client:
        yield http_client
