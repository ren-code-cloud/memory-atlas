from __future__ import annotations

import pytest
from pydantic import SecretStr, ValidationError

from memory_atlas_ai.config import Settings


def test_defaults() -> None:
    settings = Settings(internal_token=SecretStr("test-token"))
    assert settings.environment == "development"
    assert settings.host == "127.0.0.1"
    assert settings.port == 4320
    assert settings.provider == "fake"
    assert settings.prompt_version == "session-understanding-v1"
    assert settings.request_timeout_ms == 30_000


@pytest.mark.parametrize("host", ["0.0.0.0", "192.168.1.10", "example.com", "not-an-ip"])
def test_rejects_non_loopback_hosts(host: str) -> None:
    with pytest.raises(ValidationError):
        Settings(internal_token=SecretStr("test-token"), host=host)


def test_accepts_ipv6_loopback() -> None:
    settings = Settings(internal_token=SecretStr("test-token"), host="::1")
    assert settings.host == "::1"


def test_accepts_localhost() -> None:
    settings = Settings(internal_token=SecretStr("test-token"), host="localhost")
    assert settings.host == "localhost"


def test_rejects_fake_provider_in_production() -> None:
    with pytest.raises(ValidationError):
        Settings(
            environment="production",
            internal_token=SecretStr("x" * 32),
            provider="fake",
        )


def test_requires_internal_token(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("AI_INTERNAL_TOKEN", raising=False)
    with pytest.raises(ValidationError):
        Settings()
