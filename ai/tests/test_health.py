from __future__ import annotations

from httpx import ASGITransport, AsyncClient

from memory_atlas_ai.api.app import create_app
from memory_atlas_ai.config import Settings
from memory_atlas_ai.llm.errors import ProviderUnavailable
from memory_atlas_ai.llm.provider import ProviderDraft, ProviderIdentity, ProviderRequest


class NotReadyProvider:
    @property
    def identity(self) -> ProviderIdentity:
        return ProviderIdentity(name="fake")

    @property
    def ready(self) -> bool:
        return False

    async def propose(self, request: ProviderRequest) -> ProviderDraft:
        raise ProviderUnavailable("provider is not ready")


async def test_healthz(client: AsyncClient) -> None:
    response = await client.get("/healthz")
    assert response.status_code == 200
    assert response.json() == {"status": "ok"}


async def test_readyz(client: AsyncClient) -> None:
    response = await client.get("/readyz")
    assert response.status_code == 200
    assert response.json() == {"status": "ready", "provider": "fake"}


async def test_readyz_not_ready(settings: Settings) -> None:
    app = create_app(settings, NotReadyProvider())
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as client:
        response = await client.get("/readyz")
    assert response.status_code == 503
    assert response.json()["status"] == "not_ready"
    assert response.json()["provider"] == "fake"
