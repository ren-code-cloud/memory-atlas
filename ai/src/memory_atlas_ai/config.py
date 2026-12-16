from __future__ import annotations

from functools import lru_cache
from ipaddress import ip_address
from typing import Literal, Self
from urllib.parse import urlparse

from pydantic import Field, SecretStr, field_validator, model_validator
from pydantic_settings import BaseSettings, SettingsConfigDict

from .limits import (
    MAX_REFERENCE_CHARS_PER_ITEM,
    MAX_REFERENCE_ITEMS,
    MAX_REFERENCE_TOTAL_CHARS,
)

Environment = Literal["development", "test", "production"]
ProviderName = Literal["fake", "ollama"]
EmbeddingProviderName = Literal["ollama", "fake"]
RoutingMode = Literal["local", "cloud", "hybrid"]
LogLevel = Literal["DEBUG", "INFO", "WARNING", "ERROR"]


def _clean_http_url(value: str, field_name: str) -> str:
    candidate = value.strip()
    if not candidate:
        raise ValueError(f"{field_name} must be a non-empty HTTP(S) URL")
    parsed = urlparse(candidate)
    if parsed.scheme not in {"http", "https"} or not parsed.hostname:
        raise ValueError(f"{field_name} must be a valid HTTP(S) URL")
    if parsed.username is not None or parsed.password is not None:
        raise ValueError(f"{field_name} must not contain embedded credentials")
    return candidate.rstrip("/")


_WELL_KNOWN_CLOUD_BASE_URLS = {
    "openai": "https://api.openai.com/v1",
}


def _well_known_cloud_base_url(provider: str | None) -> str | None:
    if provider is None:
        return None
    return _WELL_KNOWN_CLOUD_BASE_URLS.get(provider.strip().lower())


class Settings(BaseSettings):
    model_config = SettingsConfigDict(
        env_prefix="AI_",
        extra="forbid",
        case_sensitive=False,
    )

    environment: Environment = "development"
    host: str = "127.0.0.1"
    port: int = Field(default=4320, ge=1, le=65535)
    internal_token: SecretStr = SecretStr("")
    provider: ProviderName = "fake"
    prompt_version: str = Field(default="session-understanding-v1", min_length=1, max_length=100)
    request_timeout_ms: int = Field(default=30_000, gt=0, le=600_000)
    log_level: LogLevel = "INFO"
    ollama_base_url: str = "http://127.0.0.1:11434"
    ollama_model: str = Field(default="", max_length=200)
    ollama_fallback_model: str | None = Field(default=None, max_length=200)
    embedding_provider: EmbeddingProviderName = "ollama"
    ollama_embedding_model: str = Field(default="nomic-embed-text", max_length=200)
    embedding_timeout_ms: int = Field(default=60_000, gt=0, le=600_000)
    routing_mode: RoutingMode = "local"
    cloud_fallback_enabled: bool = False
    cloud_provider: str | None = Field(default=None, max_length=100)
    cloud_model: str | None = Field(default=None, max_length=200)
    cloud_api_key: SecretStr = SecretStr("")
    cloud_base_url: str | None = None
    retrieval_enabled: bool = False
    core_base_url: str | None = None
    core_api_token: SecretStr = SecretStr("")
    retrieval_timeout_ms: int = Field(default=5_000, gt=0, le=60_000)
    retrieval_result_limit: int = Field(default=3, ge=1, le=50)
    retrieval_max_response_bytes: int = Field(default=1_000_000, gt=0, le=5_000_000)
    reference_context_max_items: int = Field(default=3, ge=1, le=10)
    reference_context_max_chars_per_item: int = Field(default=1_000, gt=0, le=10_000)
    reference_context_max_total_chars: int = Field(default=3_000, gt=0, le=50_000)

    @field_validator("host")
    @classmethod
    def validate_loopback(cls, value: str) -> str:
        candidate = value.strip()
        if candidate == "localhost":
            return candidate
        try:
            address = ip_address(candidate)
        except ValueError as error:
            raise ValueError("host must be a loopback address or localhost") from error
        if not address.is_loopback:
            raise ValueError("host must be a loopback address or localhost")
        return candidate

    @field_validator("ollama_base_url")
    @classmethod
    def validate_ollama_base_url(cls, value: str) -> str:
        return _clean_http_url(value, "ollama_base_url")

    @field_validator("ollama_model")
    @classmethod
    def validate_ollama_model(cls, value: str) -> str:
        return value.strip()

    @field_validator("ollama_embedding_model")
    @classmethod
    def validate_ollama_embedding_model(cls, value: str) -> str:
        candidate = value.strip()
        if not candidate:
            raise ValueError("ollama_embedding_model must not be empty")
        return candidate

    @field_validator("ollama_fallback_model", "cloud_provider", "cloud_model")
    @classmethod
    def validate_optional_name(cls, value: str | None) -> str | None:
        if value is None:
            return None
        candidate = value.strip()
        return candidate or None

    @field_validator("cloud_base_url")
    @classmethod
    def validate_cloud_base_url(cls, value: str | None) -> str | None:
        if value is None:
            return None
        candidate = value.strip()
        if not candidate:
            return None
        return _clean_http_url(candidate, "cloud_base_url")

    @field_validator("core_base_url")
    @classmethod
    def validate_core_base_url(cls, value: str | None) -> str | None:
        if value is None:
            return None
        candidate = value.strip()
        if not candidate:
            raise ValueError("core_base_url must be a non-empty HTTP(S) URL when set")
        return _clean_http_url(candidate, "core_base_url")

    @model_validator(mode="after")
    def validate_runtime_safety(self) -> Self:
        token = self.internal_token.get_secret_value()
        if not token:
            raise ValueError("AI_INTERNAL_TOKEN is required")
        if self.environment == "production":
            if self.provider == "fake":
                raise ValueError("fake provider is not allowed in production")
            if len(token) < 32:
                raise ValueError("production internal token must be at least 32 characters")
        if self.retrieval_enabled:
            if not self.core_base_url:
                raise ValueError("AI_CORE_BASE_URL is required when retrieval is enabled")
            if not self.core_api_token.get_secret_value():
                raise ValueError("AI_CORE_API_TOKEN is required when retrieval is enabled")
        cloud_will_be_used = self.routing_mode == "cloud" or (
            self.routing_mode == "hybrid" and self.cloud_fallback_enabled
        )
        if self.routing_mode == "local" and self.cloud_fallback_enabled:
            raise ValueError(
                "AI_CLOUD_FALLBACK_ENABLED must be false in local routing mode; "
                "local mode never uses cloud inference"
            )
        if cloud_will_be_used:
            if not self.cloud_provider:
                raise ValueError("AI_CLOUD_PROVIDER is required when cloud inference is enabled")
            if not self.cloud_model:
                raise ValueError("AI_CLOUD_MODEL is required when cloud inference is enabled")
            if not self.cloud_api_key.get_secret_value():
                raise ValueError("AI_CLOUD_API_KEY is required when cloud inference is enabled")
            if not self.cloud_base_url and not _well_known_cloud_base_url(self.cloud_provider):
                raise ValueError(
                    "AI_CLOUD_BASE_URL is required for cloud provider "
                    f"'{self.cloud_provider}' (no well-known endpoint)"
                )
        if self.reference_context_max_total_chars < self.reference_context_max_chars_per_item:
            raise ValueError("reference context total limit must cover its per-item limit")
        if self.reference_context_max_items > MAX_REFERENCE_ITEMS:
            raise ValueError("reference_context_max_items exceeds the hard safety limit")
        if self.reference_context_max_chars_per_item > MAX_REFERENCE_CHARS_PER_ITEM:
            raise ValueError("reference_context_max_chars_per_item exceeds the hard safety limit")
        if self.reference_context_max_total_chars > MAX_REFERENCE_TOTAL_CHARS:
            raise ValueError("reference_context_max_total_chars exceeds the hard safety limit")
        return self


@lru_cache(maxsize=1)
def get_settings() -> Settings:
    return Settings()
