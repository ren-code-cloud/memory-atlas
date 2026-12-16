from __future__ import annotations

import json
import logging
import time
from dataclasses import dataclass, replace
from typing import Any

import httpx
from pydantic import SecretStr

from .errors import (
    ProviderMalformedOutput,
    ProviderRateLimited,
    ProviderTimeout,
    ProviderUnavailable,
)
from .messages import build_session_messages
from .provider import ProviderDraft, ProviderIdentity, ProviderRequest

logger = logging.getLogger(__name__)

_CHAT_COMPLETIONS_PATH = "/chat/completions"
_TEMPERATURE = 0.0
# Fixed output cap: bounds latency and billed tokens on pathological output.
# Truncation surfaces as malformed output, which the router handles per policy.
_MAX_TOKENS = 8000

_WELL_KNOWN_BASE_URLS = {
    "openai": "https://api.openai.com/v1",
}


def resolve_cloud_base_url(provider: str, explicit: str | None) -> str:
    """Resolve the chat-completions base URL without guessing vendors.

    An explicit URL always wins. Otherwise only well-known provider labels
    map to an endpoint. Anything else is a startup-time error, never a
    silent default to a third party.
    """
    if explicit and explicit.strip():
        return explicit.strip().rstrip("/")
    known = _WELL_KNOWN_BASE_URLS.get(provider.strip().lower())
    if known is not None:
        return known
    raise ValueError(
        f"AI_CLOUD_BASE_URL is required for cloud provider '{provider}' (no well-known endpoint)"
    )


@dataclass(frozen=True, slots=True)
class CloudProviderConfig:
    provider: str
    model: str
    base_url: str
    api_key: SecretStr
    timeout_ms: int = 30_000


class OpenAICompatibleProvider:
    """HTTPS chat-completions inference (OpenAI-compatible API shape).

    Covers OpenAI, Azure OpenAI, OpenRouter, vLLM, and other compatible
    endpoints. No vendor SDK; plain httpx. Never retries internally: the
    router owns retry/fallback policy so billed requests are never
    duplicated implicitly.
    """

    def __init__(
        self,
        config: CloudProviderConfig,
        *,
        transport: httpx.AsyncBaseTransport | None = None,
    ) -> None:
        if not config.api_key.get_secret_value():
            raise ValueError("cloud provider requires an API key")
        self._config = CloudProviderConfig(
            provider=config.provider.strip(),
            model=config.model.strip(),
            base_url=config.base_url.rstrip("/"),
            api_key=config.api_key,
            timeout_ms=config.timeout_ms,
        )
        self._transport = transport
        self._ready = True
        self._identity = ProviderIdentity(name=self._config.provider, model=self._config.model)

    @property
    def identity(self) -> ProviderIdentity:
        return self._identity

    @property
    def ready(self) -> bool:
        return self._ready

    @property
    def timeout_ms(self) -> int:
        return self._config.timeout_ms

    def with_timeout(self, timeout_ms: int) -> OpenAICompatibleProvider:
        """A bounded-budget copy sharing the transport. No retry inside."""
        return OpenAICompatibleProvider(
            replace(self._config, timeout_ms=timeout_ms),
            transport=self._transport,
        )

    def _client(self) -> httpx.AsyncClient:
        return httpx.AsyncClient(
            base_url=self._config.base_url,
            timeout=httpx.Timeout(self._config.timeout_ms / 1000),
            transport=self._transport,
        )

    def _headers(self) -> dict[str, str]:
        # SecretStr value is used here and never logged.
        return {"Authorization": f"Bearer {self._config.api_key.get_secret_value()}"}

    async def propose(self, request: ProviderRequest) -> ProviderDraft:
        from ..nodes.redact import redact_text

        started = time.perf_counter()
        messages = [
            {"role": message["role"], "content": redact_text(message["content"])[0]}
            for message in build_session_messages(request)
        ]
        payload: dict[str, Any] = {
            "model": self._config.model,
            "messages": messages,
            "temperature": _TEMPERATURE,
            "max_tokens": _MAX_TOKENS,
            "stream": False,
            "response_format": {"type": "json_object"},
        }
        try:
            async with self._client() as client:
                response = await client.post(
                    _CHAT_COMPLETIONS_PATH, json=payload, headers=self._headers()
                )
        except httpx.TimeoutException as exc:
            raise ProviderTimeout(
                f"Cloud inference timed out after {self._config.timeout_ms}ms "
                f"(provider {self._config.provider})."
            ) from exc
        except httpx.ConnectError as exc:
            self._ready = False
            raise ProviderUnavailable(
                f"Cannot reach cloud provider at {self._config.base_url}."
            ) from exc
        except httpx.HTTPError as exc:
            self._ready = False
            raise ProviderUnavailable(f"Cloud inference failed ({type(exc).__name__}).") from exc

        if response.status_code in (401, 403):
            self._ready = False
            raise ProviderUnavailable(
                "Cloud provider rejected authentication; check AI_CLOUD_API_KEY."
            )
        if response.status_code == 429:
            raise ProviderRateLimited("Cloud provider rate limited the request")
        if response.status_code >= 400:
            raise ProviderUnavailable(
                "Cloud inference failed with status "
                f"{response.status_code} (provider {self._config.provider})."
            )
        content = _extract_content(response, self._config.provider)
        self._ready = True
        duration_ms = max(0, int((time.perf_counter() - started) * 1000))
        logger.info(
            "cloud_inference_completed provider=%s model=%s duration_ms=%d",
            self._config.provider,
            self._config.model,
            duration_ms,
        )
        return ProviderDraft(
            topics_json=content,
            model=self._config.model,
            duration_ms=duration_ms,
        )


def _extract_content(response: httpx.Response, provider: str) -> str:
    try:
        payload = response.json()
    except ValueError as exc:
        raise ProviderMalformedOutput("Cloud inference response was not valid JSON") from exc
    if not isinstance(payload, dict):
        raise ProviderMalformedOutput("Cloud inference response must be an object")
    choices = payload.get("choices")
    if not isinstance(choices, list) or not choices:
        raise ProviderMalformedOutput("Cloud inference response has no choices")
    first = choices[0]
    if not isinstance(first, dict):
        raise ProviderMalformedOutput("Cloud inference choice must be an object")
    message = first.get("message")
    if not isinstance(message, dict):
        raise ProviderMalformedOutput("Cloud inference choice has no message")
    content = message.get("content")
    if not isinstance(content, str) or not content.strip():
        raise ProviderMalformedOutput("Cloud inference response has no message content")
    try:
        parsed = json.loads(content)
    except json.JSONDecodeError as exc:
        raise ProviderMalformedOutput(
            f"Cloud model output was not valid JSON (provider {provider})"
        ) from exc
    if not isinstance(parsed, dict) or not isinstance(parsed.get("topics"), list):
        raise ProviderMalformedOutput("Cloud model output must contain a topics array")
    return content


__all__ = [
    "CloudProviderConfig",
    "OpenAICompatibleProvider",
    "resolve_cloud_base_url",
]
